# Qt 6 Quick (QML) + Rust 缩略图系统架构设计方案

## 1. 设计目标与核心原则

本方案面向基于 **Qt 6 Quick (QML) + Rust** 构建的高性能本地视觉素材管理工具，旨在海量素材（数万至数十万级）瀑布流浏览、多高分屏切换以及局域网 NAS / 机械硬盘存储场景下，同时兼顾**满帧滚动流畅度**与 **HiDPI 屏幕画质锐度**。

核心设计原则如下：
1. **磁盘分桶与渲染策略解耦**：采用**离散像素桶**适配不同分辨率显示器，避免多屏拖动窗口或跨设备同步引发缓存雪崩。
2. **WebP 统一缓存格式**：以有损 WebP（支持透明通道与高压缩率）替代传统 PNG，在同等磁盘与 I/O 预算下提供更高一档的缩略图分辨率。
3. **异步可控与零拷贝渲染**：通过 `QQuickAsyncImageProvider` 结合 LIFO 队列、原子取消令牌与预乘 Alpha 零拷贝移交，确保 UI 主线程与 SceneGraph 渲染线程始终流畅。
4. **双档位无感切换**：提供**性能档（Speed）**与**质量档（Quality）**，切换时采用「即时渲染切换 + 后台懒升级」，禁止全库清空重建。

---

## 2. 显示器分辨率自适应策略（离散像素桶）

禁止直接使用显示器精确分辨率或窗口实时像素尺寸作为缩略图生成规格，否则在多显示器（例如 1080p 副屏与 4K 主屏）之间拖动窗口时，会导致缓存反复失效。

### 2.1 屏幕探针与像素桶映射

在应用启动及监听到 `QGuiApplication::screenAdded`、`QScreen::logicalDotsPerInchChanged` 信号时，遍历当前所有可用显示器，计算最大物理像素宽度：

$$W_{\text{phys}} = W_{\text{logical}} \times \text{DPR}$$

结合瀑布流常见卡片逻辑宽度（约 260dp 至 360dp），将显示环境向上吸附至以下 **4 个标准像素桶**：

| 显示器档位 | 典型屏幕配置（物理宽 / 缩放比） | 性能档基准边长 | 质量档基准边长 | 常规位图跳过缩略图阈值 |
| :--- | :--- | :---: | :---: | :--- |
| **S 档 (FHD)** | 1920 $\times$ 1080 @ 100%~125% | **384px** | **512px** | 长边 $\le$ 512px |
| **M 档 (2K / QHD)** | 2560 $\times$ 1440 @ 100%~125% | **512px** | **768px** | 长边 $\le$ 768px |
| **L 档 (4K HiDPI)** | 3840 $\times$ 2160 @ 150%~200% | **512px** | **768px ~ 1024px** | 长边 $\le$ 1024px |
| **XL 档 (5K / 6K)** | $\ge$ 5120 $\times$ 2880 @ 200% | **768px** | **1024px** | 长边 $\le$ 1280px |

**直通跳过规则：**
* **基础位图（JPG、PNG、WebP、BMP）**：若原图长边未超过当前档位「跳过阈值」且文件体积 $< 512\text{ KB}$，则不生成磁盘缩略图，浏览时直接读取原图。
* **非基础与专业格式（PSD、AI、PDF、HEIC、AVIF、JXL、OpenEXR、RAW、SVG、字体、视频等）**：无论原图尺寸大小，均**强制生成** WebP 缩略图。

### 2.2 超长图与宽全景图防糊策略

瀑布流卡片按**列宽**排版。若统一按「长边 $\le$ 基准边长」等比缩放，一张 $1000 \times 8000$ 的长海报会被压成 $96 \times 768$，在列表中严重发虚。因此按宽高比 $R = \frac{W}{H}$ 实施分级缩放：

1. **常规比例图（$0.4 \le R \le 2.5$）**：按**长边 = 基准边长**等比缩放。
2. **极端长图 / 宽全景图（$R < 0.4$ 或 $R > 2.5$）**：
   * 改按**短边 = 基准边长 $\times\ 0.75$** 进行等比缩放，确保卡片列宽方向的清晰度。
   * 同时对长边施加硬性像素封顶：**性能档上限 1600px，质量档上限 3072px**。
   * 若缩放后长边仍超过硬上限，则对源图执行**顶部裁切（长图）或居中裁切（宽全景图）**生成列表预览图，并在元数据中标记 `is_cropped = 1`，防止超大 GPU 纹理撑爆显存或超出 `GL_MAX_TEXTURE_SIZE`。

---

## 3. 性能档 vs. 质量档全链路规范

### 3.1 双档位核心参数对比

| 维度 | 性能档（Speed） | 质量档（Quality） |
| :--- | :--- | :--- |
| **WebP 编码参数** | 有损 `Q=75`、`method=1`、关闭 `use_sharp_yuv` | 有损 `Q=85`、`method=2`、开启 `use_sharp_yuv`、Alpha `Q=90` |
| **单张预估体积** | 15 ~ 45 KB | 45 ~ 110 KB |
| **Rust 降采样滤波** | `Bilinear` 或 `CatmullRom`（sRGB 空间直算） | 线性光空间转换 + `Lanczos3`（或 `Mitchell`） |
| **色彩与 HDR 处理** | 近似快速 Tone Mapping 到 8-bit sRGB，跳过复杂 ICC 转换 | 完整 ICC 色彩转换（准确还原 CMYK / Display P3）+ 高保真 HDR Tone Mapping |
| **列表放大策略（LOD）** | **严格锁定缩略图**，拉大卡片滑块也不解码原图，全程锁帧 | **静止双阶段升级**：快速滚动时看缩略图；停稳 150~200ms 且满足触发阈值时，后台异步降采样原图淡入替换 |
| **QML 纹理与过滤** | `mipmap: false`，严格控制显存占用 | `mipmap: true`（大幅消除高分屏缩小细节时的闪烁与摩尔纹，显存约增 33%） |
| **内存 LRU 上限** | 保守档（256 MB ~ 384 MB） | 宽松档（512 MB ~ 1024 MB，视系统物理内存动态计算） |

### 3.2 档位切换的「懒升级（Lazy Upgrade）」机制

当用户在设置中将「性能档」切换为「质量档」（或将窗口迁移至更高分辨率的显示器）时，**严禁清空现有缓存并触发全库重建**：

1. **即时生效层**：立即更新 QML 侧 `mipmap` 开关、调整 Rust 侧内存 LRU 容量上限、启用/禁用列表静止 LOD 原图升级逻辑。
2. **后台懒升级层**：在 SQLite 中记录每张缩略图当前已落盘的 `(bucket_size, tier)`。仅当素材滚入当前视口且已缓存规格低于目标规格时，先立刻渲染现有旧缩略图占位，同时向低优先级后台队列投递重生成任务；高质量 WebP 生成完成后通过版本号/信号通知 QML 无缝热替换纹理。

---

## 4. Qt 6 Quick (QML) 渲染与请求层设计

### 4.1 `QQuickAsyncImageProvider` URI 协议规范

在 C++ / CXX-Qt 桥接层注册自定义异步图像提供器 `thumb`，统一请求 URI 格式：

```text
image://thumb/{asset_id}?tier={speed|quality}&bucket={384|512|768|1024}&v={revision}
```

* `tier`：当前渲染模式（`speed` 或 `quality`）。
* `bucket`：由当前显示器档位与视图尺寸共同决定的目标像素桶。
* `v`：缓存修订版本号，当后台懒升级完成后递增该值，精准触发单个卡片刷新而不重建整页模型。

### 4.2 `sourceSize` 离散步进量化（防滑块拖拽卡死）

切勿将 `Image.sourceSize.width` 直接绑定到连续变化的 `width * Screen.devicePixelRatio`。用户在拖动底部缩略图大小滑块时，每变化 1px 都会迫使 Qt 销毁旧 GPU 纹理并向 Rust 发起新一轮解码请求，引发严重掉帧。

正确实现应对 `sourceSize` 做**离散步进吸附**，并关闭 Qt 默认的全局 `cache`（交由 Rust 侧精确可控的 LRU 内存缓存接管）：

```qml
Image {
    id: thumbImage

    property real physicalWidth: width * Screen.devicePixelRatio
    // 将连续物理宽度吸附到离散像素桶，防止缩放滑块拖动时触发高频重解码
    property int quantizedSize: physicalWidth <= 256 ? 256 :
                                physicalWidth <= 384 ? 384 :
                                physicalWidth <= 512 ? 512 :
                                physicalWidth <= 768 ? 768 : 1024

    source: "image://thumb/" + model.assetId
            + "?tier=" + appSettings.thumbMode
            + "&bucket=" + quantizedSize
            + "&v=" + model.thumbRevision
    sourceSize.width: quantizedSize

    asynchronous: true
    cache: false
    smooth: true
    mipmap: appSettings.thumbMode === "quality"
    fillMode: Image.PreserveAspectFit
}
```

### 4.3 质量档静止双阶段 LOD 升级

仅在**质量档**下启用，用于解决用户将列表卡片滑块拉得很大（超过缩略图像素桶）时的清晰度需求：

1. **滚动阶段**：监听 `GridView.moving` / `flicking`。只要列表处于滚动中，所有卡片强制展示本地 WebP 缩略图，立即取消任何排队中的原图 LOD 任务。
2. **静止判定**：列表停止滚动后启动 `150ms ~ 200ms` 延迟定时器（Debounce）。
3. **触发条件**：仅针对当前处于视口内（Visible）的常规图像卡片，当满足以下条件时发起异步高清加载：
   $$W_{\text{card\_phys}} > W_{\text{thumb}} \times 1.25$$
4. **无缝替换**：Rust 侧按当前视口所需物理尺寸对原图降采样，完成后通过叠层 `Image` 做 `120ms` 透明度淡入（`OpacityAnimator`）替换低清缩略图。

---

## 5. Rust 后端解码、调度与零拷贝管线

### 5.1 LIFO 优先级调度与取消令牌

快速甩动数万张素材列表时，传统 FIFO 队列会导致屏幕停留后仍需等待几百张已划出屏幕的废弃任务解码完成。

* **原子取消令牌**：当 `GridView` 回收滑出视口的 Delegate 时，Qt 会自动触发 `QQuickImageResponse::cancel()`。将其桥接至 Rust 侧的 `Arc<AtomicBool>`。工作线程在「出队时」、「解码前」、「缩放前」三个检查点校验取消标志，已取消任务直接丢弃。
* **多级 LIFO 调度队列**：
  * **高优先级（LIFO 栈）**：当前视口内的缩略图读取与解码请求，保证最后停留在用户眼前的素材最先出图。
  * **中优先级（FIFO）**：视口上下各 1~2 屏的预加载请求。
  * **低优先级（限速后台）**：批量导入建库生成与切换质量档后的懒升级任务。
* **线程池留白**：Rust 图像处理线程池并发数设为：
  $$N_{\text{workers}} = \max(2, N_{\text{CPU}} - 2)$$
  至少保留 2 个逻辑核心给 Qt 主事件循环与 GPU SceneGraph 渲染线程，杜绝交互卡顿。

### 5.2 格式分级解码与编码提速

针对不同素材格式走最优快速路径，避免不必要的全尺寸光栅化：

1. **JPEG（最常见摄影与电商图）**：使用 `turbojpeg`（libjpeg-turbo）开启 **DCT 硬件级缩尺解码（1/2、1/4、1/8）**，直接解出最接近目标像素桶的尺寸再交给 `fast_image_resize` 微调，速度较全图解码提升 4~8 倍。
2. **RAW / PSD / AI / PDF**：优先解析并提取文件内嵌的高清预览图（如 RAW 的 EXIF JPEG 预览、PSD 顶层 Composite 复合像素数据），仅在无内嵌预览或进入详情页时才执行完整解码。
3. **HDR / CMYK 素材**：
   * 性能档：直接采样并执行快速线性/Reinhard 映射至 8-bit sRGB。
   * 质量档：通过 ICC 引擎（如 `lcms2` / `qcms`）完成 CMYK/P3 到 sRGB 的色域映射，对 EXR/AVIF/Ultra HDR 执行保高光细节的 Tone Mapping（如 ACES / AgX 简化曲线）。

**Rust WebP 编码参数参考：**

```rust
pub struct WebpThumbConfig {
    pub quality: f32,
    pub method: i32,
    pub use_sharp_yuv: bool,
    pub alpha_quality: i32,
}

pub fn config_for_tier(is_quality: bool) -> WebpThumbConfig {
    if is_quality {
        WebpThumbConfig {
            quality: 85.0,
            method: 2,          // 体积与编码耗时的甜点位
            use_sharp_yuv: true, // 缓解细文字、UI 线框与高饱和红蓝边缘发虚
            alpha_quality: 90,
        }
    } else {
        WebpThumbConfig {
            quality: 75.0,
            method: 1,          // 极速编码，大幅降低批量入库 CPU 占用
            use_sharp_yuv: false,
            alpha_quality: 80,
        }
    }
}
```

### 5.3 预乘 Alpha 零拷贝移交 `QImage`

为消除 Rust 到 Qt 之间的整图内存拷贝及主线程像素格式转换开销：

1. Rust 侧解码或缩放完成后，直接输出 **RGBA8888 预乘 Alpha（Premultiplied）** 连续字节缓冲（`Box<[u8]>`），精确对齐 `QImage::Format_RGBA8888_Premultiplied`。Qt Quick RHI 上传该格式至 GPU 时无需额外转换。
2. 使用 `Box::into_raw` 将内存裸指针连同宽、高、行跨距（`bytes_per_line`）跨 FFI 传递给 C++，构造 `QImage` 时绑定自定义释放回调（`QImageCleanupFunction`），待 Qt 销毁 `QImage` 时回调 Rust 的 `Box::from_raw` 安全回收内存，全程零 `memcpy`。

---

## 6. 存储分层架构与 SQLite 元数据管理

### 6.1 原图库与本地 SSD 缓存分离

无论用户的原图素材库位于本地机械硬盘还是局域网 NAS（SMB / WebDAV），缩略图缓存**默认独立存放在本地高速 SSD 目录**中，彻底隔离网络延迟与机械盘寻道开销。若用户显式开启「跨设备同步缩略图」选项，再支持将缓存同步至库目录内。

### 6.2 二级哈希分片目录结构

为避免单目录下堆积数万个小文件导致文件系统（尤其是 NTFS）元数据检索变慢，缩略图按 Asset 内容哈希的前两位进行二级目录分片存储：

```text
{local_cache_root}/
└── thumbs/
    ├── 384/
    │   └── a3/
    │       └── a3f9c812e4b0...webp
    ├── 512/
    ├── 768/
    └── 1024/
```

### 6.3 SQLite 缓存元数据表设计

通过 SQLite 记录缩略图状态，在列表启动加载时直接走内存/数据库查询，避免对磁盘发起海量 `stat()` 系统调用：

```sql
CREATE TABLE IF NOT EXISTS thumb_cache (
    asset_id         TEXT    PRIMARY KEY,
    file_mtime_ns    INTEGER NOT NULL, -- 原文件修改时间戳，用于判定失效重建
    bucket_size      INTEGER NOT NULL, -- 当前已生成的像素桶（384/512/768/1024）
    tier             INTEGER NOT NULL, -- 0 = Speed, 1 = Quality
    thumb_width      INTEGER NOT NULL, -- 实际缩略图物理宽
    thumb_height     INTEGER NOT NULL, -- 实际缩略图物理高
    is_cropped       INTEGER NOT NULL DEFAULT 0, -- 极端长图/宽图裁切标记
    byte_size        INTEGER NOT NULL, -- WebP 文件字节数，用于磁盘配额统计
    last_accessed_at INTEGER NOT NULL  -- 用于后台磁盘 LRU 淘汰清理
);

CREATE INDEX IF NOT EXISTS idx_thumb_lru ON thumb_cache(last_accessed_at);
```

* **磁盘配额与自动清理**：支持用户设置本地缩略图缓存上限（默认如 `4 GB` 或 `8 GB`）。当累计 `byte_size` 超限时，后台低优先级任务按 `last_accessed_at` 淘汰最久未访问的 WebP 文件（优先清理历史低档位或旧像素桶文件）。

---

## 7. Rust 核心依赖选型参考

| 模块职责 | 推荐 Rust Crates | 选型说明 |
| :--- | :--- | :--- |
| **高质量缩放** | `fast_image_resize` | 支持 AVX2 / SSE4.1 / NEON SIMD 加速，内置 sRGB 与线性空间转换，支持 `Lanczos3` / `Mitchell` / `CatmullRom` |
| **WebP 编解码** | `libwebp-sys` / `webp` | 完整暴露 `method`、`use_sharp_yuv`、`alpha_quality` 等关键调优参数 |
| **JPEG 极速缩尺解码** | `turbojpeg`（或 `zune-jpeg`） | `turbojpeg` 支持 DCT 硬件级 1/2~1/8 缩尺解码，速度优势明显 |
| **色彩管理 (ICC)** | `lcms2` / `qcms` | 支持 CMYK / Display P3 / AdobeRGB 到 sRGB 的准确色域转换 |
| **内存 LRU 缓存** | `moka` | 高并发无锁缓存，原生支持按像素字节大小（Weigher）控制总内存上限 |
| **并发与调度** | `rayon` + `crossbeam` | 构建可控线程数的隔离池与无锁多级 LIFO 调度队列 |