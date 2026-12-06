# 桌面端图片/素材管理器开发计划文档

> **填写说明**：文中标注 `[待填写]` 的字段为项目定制信息，由开发者手动填写，AI 禁止代填。

> **修订说明（v1.3）**：
>
> * 在第五章新增「沉浸式大图预览（Lightbox）与底部悬浮操作栏」完整交互与性能规范（0ms 缩略图秒开 + 原图静默替换、双向预加载与连按防抖、光标缩放/锁定缩放/镜像/底色切换、三段式自动隐身悬浮栏及插件接管机制）。
>
> * 在第九章 WBS 中新增 `asset-preview://` 协议（承接 PSD/RAW/CMYK 高清 sRGB 预览流与 SSD 临时 LRU 缓存），并细化前端看图模块与插件 `preview.actions` 扩展点。
>
> * 在第十一章风险预案中补充机械硬盘高速连翻堵塞与非原生格式黑屏的应对方案。

## 一、 项目基本信息

| **项目字段**        | **内容**                                              |
| ------------------- | ----------------------------------------------------- |
| **项目名称**        | `MiaoPic`                                             |
| **文档版本**        | v1.3（补充大图预览与悬浮栏规范）                      |
| **目标发布平台**    | `Windows (x64) 优先`                                  |
| **核心目标用户**    | 电商设计师 / AI 绘图创作者 / 游戏原画师 / 个人摄影师  |
| **核心差异化卖点**  | 支持本地文件夹直连不拷贝 + AI 语义搜图 + 开放插件市场 |
| **开源 / 商业模式** | 开源免费                                              |
| **开源许可证**      | `GPL-3.0`                                             |
| **计划立项日期**    | 2026年11月22日                                        |

## 二、 核心性能指标与产品边界

### 1. 性能与容量目标（SLA）

* **单库设计承载量**：日常丝滑区 **50 万 \~ 100 万张**，极限验证未知。

* **冷启动时间**：暂无，可以 Eagle 为基准（插件全部采用 Manifest 懒加载，不阻塞启动）。

* **检索响应时间**：十万级以上素材的关键词、标签与色彩筛选响应低于 **50 ms**。

* **滚动帧率**：虚拟瀑布流快速滚动稳定 **60 fps**，内存占用尽量低。

* **导入吞吐量**：NVMe SSD 环境下，Rust 并行缩略图生成与入库速度达到 **200 \~ 400 张/秒**。

### 2. 基础支持范围与格式边界

* **存储模式**：支持 **托管库模式**（导入接管，库内强制存相对路径，支持跨端同步）与 **本地索引模式**（监听原目录，不移动文件，专注单机高速管理）。

* **一期支持格式**：

  * **核心原生内置**：JPG、PNG、WebP、GIF、BMP、SVG、PSD、TIFF、RAW。

  * **首期官方格式插件**：MP4 视频。

* **进阶格式策略**：3D 模型、Blender、字体、Figma 等通过**格式插件**扩展支持。

* **特殊格式解码与验收边界**：

  * **PSD 深度支持**：极速提取 PSD 内嵌复合预览图生成缩略图 + 大图预览 + CMYK 色彩准确还原，并解析展示 PSD 尺寸、DPI、色彩模式与**图层树结构**。

  * **MP4 视频**：移出核心 Rust 引擎，改为首期**官方格式插件**实现缩略图抽帧与预览解码。

  * **相机 RAW**：引入 `LibRaw` / `rawloader` 做完整 RAW 显影解码（覆盖无内嵌预览的冷门格式，与 `GPL-3.0` 许可证兼容）。

  * **SVG 栅格化**：统一使用纯 Rust 的 `resvg` 生成缩略图，预览时直接交由浏览器原生矢量渲染。

## 三、 技术栈与工程结构

### 1. 核心技术选型

* **桌面框架**：Electron + `electron-vite`

* **前端框架**：Vue 3 + TypeScript + Pinia + `shadcn-vue` + `paneforge` + Tailwind CSS

* **原生引擎**：Rust + NAPI-RS（编译为 `.node` 原生模块，自动生成 `.d.ts` 类型）

* **本地数据库**：SQLite（`rusqlite` 静态编译，开启 WAL 模式 + FTS5 中文分词 + 预留 `sqlite-vec` 向量扩展）

* **跨端同步传输层**：`Apache OpenDAL`（纯 Rust 异步统一存储抽象，一套接口原生对接 WebDAV / S3 / R2 / OSS / MinIO / SMB 挂载盘）

* **色彩管理引擎**：`lcms2` 或 `qcms`（确保 CMYK / Adobe RGB / Display P3 素材缩略图准确转换至 sRGB，防止色偏与反色）

* **包管理与构建**：pnpm Monorepo + GitHub Actions 跨平台矩阵编译 + `electron-builder`

### 2. Monorepo 目录规划

```
project-root/
├── apps/desktop/              # Electron 主进程、Preload 脚本与 Vue 3 渲染进程
├── crates/core-engine/        # Rust 核心引擎（解码、色彩管理、缩略图、SQLite、文件监听、同步引擎）
├── packages/plugin-sdk/       # 对外发布的插件开发 SDK、TS 类型与脚手架工具
├── packages/shared-types/     # 主进程、渲染进程与插件共享的协议与数据结构
└── plugins-official/          # 官方内置插件（用于验证插件 API 完备性）
```

## 四、 UI 设计规范与视觉体系

> 本章为 UI 组件库与视觉基线选型：**`shadcn-vue` + `paneforge` + Tailwind CSS**。

### 1. 暗黑配色的铁律：0 饱和度纯中性灰

桌面端图片管理器的暗黑配色有一条铁律：**所有背景灰阶必须保持 0 饱和度（纯中性灰）**。不要使用自带蓝调的 Tailwind `slate` 或偏冷的 `zinc`，否则背景色偏会直接干扰设计师对图片真实色彩的判断。

表面层级用微小的亮度阶梯和 `1px` 低对比度边框区分，而不是靠厚重的投影。

### 2. 表面层级与色彩 Token（已统一数值）

| **语义角色**                  | **CSS 变量**         | **Hex 色值**               | **用途说明**                                            |
| ----------------------------- | -------------------- | -------------------------- | ------------------------------------------------------- |
| **Canvas（主画布）**          | `--bg-canvas`        | `#121212`                  | 中间瀑布流/网格底层背景，避免纯黑 `#000` 造成的视觉光晕 |
| **Chrome（侧栏/顶栏）**       | `--bg-chrome`        | `#181818`                  | 左侧文件夹树、右侧检查器、顶部标题栏与悬浮岛底色        |
| **Surface（控件/卡片底）**    | `--bg-surface`       | `#202020`                  | 输入框底色、图片加载占位骨架、标签胶囊默认背景          |
| **Hover（悬停态）**           | `--accent`           | `#282828`                  | 侧边栏条目悬停、图标按钮悬停、菜单项高亮                |
| **Popover（浮层/菜单）**      | `--popover`          | `#1E1E1E`                  | 右键菜单、`Cmd+K` 命令面板、下拉框（配合 `1px` 亮边框） |
| **Border Subtle（弱分割线）** | `--border`           | `#242424`                  | 面板之间的 `1px` 分割线、检查器内部分区线               |
| **Border Strong（控件边框）** | `--input`            | `#333333`                  | 输入框默认边框、弹窗与右键菜单外框                      |
| **Text Primary（主文字）**    | `--foreground`       | `#EDEDED`                  | 标题、当前选中文件夹、核心数值（比纯白更耐看）          |
| **Text Secondary（次文字）**  | `--muted-foreground` | `#A0A0A0`                  | 属性名（如“尺寸”、“格式”）、未选中侧栏项、副标题        |
| **Text Muted（弱提示）**      | `--text-muted`       | `#666666`                  | 文件夹图片计数、快捷键提示（`⌘K`）、占位符              |
| **Accent（主强调色）**        | `--primary`          | `#3B82F6`                  | 图片选中框、橡皮筋框选框、激活按钮与焦点环（科技蓝）    |
| **Selection Fill（框选底）**  | `--selection-fill`   | `rgba(59, 130, 246, 0.15)` | 拖拽框选遮罩、多选状态下的轻量底色                      |

### 3. 桌面级紧凑字号与尺寸规范

网页默认 `14px/16px` 字号和 `40px` 按钮高度在桌面软件里会显得极其笨重，全局下压一档：

| **元素类型**             | **尺寸规范**            | **Tailwind 类参考**          | **说明**                                             |
| ------------------------ | ----------------------- | ---------------------------- | ---------------------------------------------------- |
| **基础界面字号**         | `12px` / 行高 `16px`    | `text-[12px] leading-4`      | 侧栏树、检查器属性、右键菜单、筛选栏                 |
| **正文 / 弹窗标题**      | `13px` \~ `14px`        | `text-[13px]` / `text-sm`    | 设置页标题、命令面板主列表、弹窗头部                 |
| **微标 / 计数 / 快捷键** | `11px` / 行高 `14px`    | `text-[11px] leading-[14px]` | 文件夹右侧计数、图片底部尺寸角标、`Ctrl+K` 键帽      |
| **标准控件高度**         | `28px`（紧凑 `24px`）   | `h-7`（紧凑 `h-6`）          | 搜索框、下拉选择器、工具栏按钮、树节点行高           |
| **顶部标题/工具栏高度**  | `38px` \~ `40px`        | `h-10`                       | 兼顾 Windows `titleBarOverlay` 与 macOS 红绿灯居中   |
| **图标尺寸**             | `14px` \~ `16px`        | `w-3.5 h-3.5` / `w-4 h-4`    | 搭配 `lucide-vue-next` 的 `stroke-width="1.75"`      |
| **标准圆角**             | `6px`（小元素 `4px`）   | `rounded-md` / `rounded`     | 按钮、输入框、图片卡片；大弹窗/悬浮岛用 `rounded-xl` |
| **侧栏默认宽度**         | 左 `220px` / 右 `260px` | 最小 `180px` / 最大 `360px`  | 保证 1080p 屏幕下中间画廊仍有充足横向空间            |

### 4. `shadcn-vue` 主题变量配置（`main.css`）

以下配置直接兼容 Tailwind CSS v4 + `shadcn-vue`（色值已与 4.2 表格完全对齐），内置桌面端防误选、等宽数字、透明棋盘格底纹与极细滚动条：

```
@import "tailwindcss";

:root,
.dark {
  /* 基础表面层级 */
  --bg-canvas: #121212;
  --bg-chrome: #181818;
  --bg-surface: #202020;
  --text-muted: #666666;
  --selection-fill: rgba(59, 130, 246, 0.15);

  /* shadcn-vue 核心语义 Token 映射 */
  --background: #121212;
  --foreground: #ededed;

  --card: #181818;
  --card-foreground: #ededed;

  --popover: #1e1e1e;
  --popover-foreground: #ededed;

  --primary: #3b82f6;
  --primary-foreground: #ffffff;

  --secondary: #242424;
  --secondary-foreground: #ededed;

  --muted: #202020;
  --muted-foreground: #a0a0a0;

  --accent: #282828;
  --accent-foreground: #ededed;

  --destructive: #ef4444;
  --destructive-foreground: #ffffff;

  --border: #242424;
  --input: #333333;
  --ring: var(--primary);

  --radius: 0.375rem; /* 6px */
}

/* 桌面端基础质感修正 */
html, body {
  background-color: var(--bg-canvas);
  color: var(--foreground);
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", "Microsoft YaHei UI", sans-serif;
  font-size: 12px;
  -webkit-font-smoothing: antialiased;
  overflow: hidden;
  user-select: none;
}

/* 仅在输入框、备注和元数据值区域允许选中文字 */
input, textarea, [data-selectable="true"] {
  user-select: text;
}

/* 尺寸、文件大小、EXIF 数值等强制等宽对齐，防止快速切图时数字跳动 */
.tabular-nums {
  font-variant-numeric: tabular-nums;
}

/* 透明图片（PNG/SVG/WebP）预览底纹 */
.checkerboard-bg {
  background-color: #1a1a1a;
  background-image:
    linear-gradient(45deg, #242424 25%, transparent 25%),
    linear-gradient(-45deg, #242424 25%, transparent 25%),
    linear-gradient(45deg, transparent 75%, #242424 75%),
    linear-gradient(-45deg, transparent 75%, #242424 75%);
  background-size: 12px 12px;
  background-position: 0 0, 0 6px, 6px -6px, -6px 0;
}

/* Chromium / Electron 极简暗黑滚动条 */
::-webkit-scrollbar {
  width: 8px;
  height: 8px;
}
::-webkit-scrollbar-track {
  background: transparent;
}
::-webkit-scrollbar-thumb {
  background: rgba(255, 255, 255, 0.14);
  border-radius: 4px;
  border: 2px solid transparent;
  background-clip: content-box;
}
::-webkit-scrollbar-thumb:hover {
  background: rgba(255, 255, 255, 0.28);
  border: 2px solid transparent;
  background-clip: content-box;
}
```

### 5. 主界面布局骨架：可折叠双栏 + 悬浮底栏 + 按需悬浮检查器

* 使用 `paneforge` 实现**左侧可折叠导航 + 右侧全屏主画廊**双栏结构（1px 视觉线 + 5px 隐形拖拽热区）。

* 移除常驻顶部多维筛选条与右侧固定栏：搜索与多维筛选合并进顶部居中 **Omni-Bar**；视图/缩放/色卡收进底部 **Floating Dock**；右侧属性检查器默认收起，按 `I` 或点击按钮以悬浮抽屉滑出，不挤压画廊重排。

```
<script setup lang="ts">
import { PaneGroup, Pane, PaneResizer } from 'paneforge'
</script>

<template>
  <div class="relative flex h-screen w-screen flex-col bg-[var(--bg-canvas)] text-foreground">
    <!-- 顶部极简标题栏（保留 Electron titleBarOverlay 区域） -->
    <header class="flex h-10 shrink-0 items-center justify-between border-b border-border bg-[var(--bg-chrome)] px-3 [-webkit-app-region:drag]">
      <div class="flex items-center gap-2 [-webkit-app-region:no-drag]"><!-- 折叠左侧栏 / 导航历史 --></div>
      <div class="w-[420px] [-webkit-app-region:no-drag]"><!-- Omni-Bar 指令搜索胶囊 / Ctrl+K --></div>
      <div class="flex items-center gap-2 pr-32 [-webkit-app-region:no-drag]"><!-- 检查器开关(I) / 预留系统窗口控制区 --></div>
    </header>

    <!-- 主体双栏 -->
    <PaneGroup direction="horizontal" auto-save-id="main-layout-v2" class="flex-1 overflow-hidden">
      <Pane :default-size="16" :min-size="12" :max-size="25" collapsible class="bg-[var(--bg-chrome)]">
        <aside class="h-full overflow-y-auto p-2"><!-- 文件夹树 / 智能文件夹 / 标签 --></aside>
      </Pane>

      <PaneResizer class="group relative w-[1px] bg-border transition-colors hover:bg-primary data-[resize-handle-state=drag]:bg-primary">
        <div class="absolute inset-y-0 -left-1 -right-1 z-10 cursor-col-resize" />
      </PaneResizer>

      <Pane :default-size="84" :min-size="50" class="relative flex flex-col bg-[var(--bg-canvas)]">
        <!-- 虚拟瀑布流 / 白板主容器：务必加上 [overflow-anchor:none] -->
        <main class="relative flex-1 overflow-y-auto pb-20 [overflow-anchor:none]"><!-- Virtual Masonry / Moodboard --></main>
        <!-- 底部居中悬浮胶囊 Dock / 多选上下文操作条 -->
        <div class="pointer-events-none absolute inset-x-0 bottom-4 z-20 flex justify-center"><!-- Floating Dock --></div>
      </Pane>
    </PaneGroup>

    <!-- 右侧按需滑出的悬浮属性检查器（不挤压画廊重排） -->
    <aside class="fixed top-12 right-3 bottom-3 z-30 w-[280px] rounded-xl border border-border bg-[var(--bg-chrome)]/95 shadow-2xl backdrop-blur-md">
      <!-- 预览缩略图、主色调色卡、标签、尺寸/EXIF、插件扩展面板 -->
    </aside>
  </div>
</template>
```

### 6. 图片卡片与检查器的 3 个细节规范

1. **卡片选中态不要改变布局尺寸**：图片卡片被选中时，用 `ring-2 ring-primary ring-offset-1 ring-offset-[var(--bg-canvas)]`（或 `outline`），不要用切换 `border-2` 的方式，防止点击选中瞬间图片产生 1\~2px 抖动。

2. **检查器键值对用固定双列 Grid**：右侧面板展示分辨率、体积、格式、创建时间等属性时，统一用 `grid grid-cols-[72px_1fr] items-center gap-y-1.5`，左侧属性名用 `text-muted-foreground`，右侧属性值加 `tabular-nums truncate` 并标注 `data-selectable="true"` 方便复制。

3. **为插件预留 CSS 变量契约**：把 `--bg-canvas`、`--bg-chrome`、`--bg-surface`、`--border`、`--primary` 等变量作为官方设计规范写进 `plugin-sdk` 文档，保证插件 `iframe` 或声明式面板无缝融入视觉体系。

## 五、 核心交互设计（差异化体验）

### 1. 悬浮底栏 + 按需检查器（与第四章 4.5 布局骨架配套）

* **通透画布**：默认只留左侧极简导航 + 右侧超大画廊，并支持一键隐藏左侧栏进入全屏纯图流。

* **底部悬浮胶囊栏（Floating Dock）**：将视图切换（瀑布流 / 网格 / 白板）、缩放滑块、色卡筛选、排序收进屏幕底部居中的悬浮胶囊。

* **按需检查器**：右侧属性面板默认收起；点击信息按钮或按快捷键 `I` 时以悬浮卡片滑出，不挤压画廊重排。

### 2. 用“指令胶囊搜索框（Omni-Bar）”替代厚重的多维筛选条

* 将多维筛选合并成一个居中的搜索胶囊：既可点击下拉选条件，也可直接输入指令并实时转成可点击删除的 Token 胶囊（例如敲 `W+2000`、`F=PNG`、`*+4`），未筛选时界面保持极简。

* 具体语法与实现见「六、指令搜索（Omni-Bar 查询语言）规范」。

### 3. “多选悬浮操作条”替代传统右键菜单依赖

* 在画廊中框选或多选 2 张以上图片时，屏幕底部自动切换为**上下文悬浮操作条**：显示 `已选 N 项 | 打标 | 移至分组 | 并排对比 | 运行插件 | 删除`，减少鼠标跨屏移动并提高插件动作曝光度。

### 4. 在视图模式里加入“自由白板（Moodboard）”

* 在视图切换中加入**自由画布模式**，支持把参考图拖入自由缩放、重叠、放入小画板分组、贴文字注释、跨组对齐以及 PureRef 风格规格化。

* 数据模型与实现规范见「七、白板（Moodboard）数据模型与实现规范」。

### 5. 沉浸式大图预览（Lightbox）与底部悬浮操作栏

选中素材按 **`Space`** 进入大图预览，按 **`←` / `→`** 翻看上一张/下一张，按 **`Space` / `Esc`** 退出。结合「缓存与原图分离」及插件架构，大图预览遵循以下四层设计：

#### 5.1 翻图性能与分级加载管线

1. **0ms 无缝出图（缩略图秒开 + 原图静默替换）**：打开预览或切换图片的瞬间，先直接用 SSD 中的 `asset-thumb://` 缩略图按目标尺寸撑满画布（绝不出现黑屏或转圈 Loading）；后台异步加载高清图并调用 `img.decode()`，解码完成后在同一帧内无缝替换 `src`。

2. **双向预加载 + 快速连按防抖**：停留在第 $N$ 张时，静默预加载并解码 $N-1$ 与 $N+1$ 两张高清图；按住 `←` / `→` 高速连翻时，对高清原图请求做 **120ms\~150ms 防抖** 并通过 `AbortController` 取消途经图片的原图加载，连翻过程仅刷 SSD 缩略图，停稳后再读取机械硬盘或 NAS 中的原图。

3. **非原生格式走 `asset-preview://` 协议**：对于 Chromium `<img>` 无法直接渲染的 **PSD、CMYK TIFF、相机 RAW**，通过新增的 `asset-preview://` 协议由 Rust 按需提取高清复合预览图并经 `lcms2` / `qcms` 转换至 sRGB，写入 SSD 临时 LRU 缓存后流式返回。

4. **退出预览时的画廊滚动同步**：翻图后按 `Space` / `Esc` 退出时，背后虚拟瀑布流同步更新选中态；若当前素材不在视口内，自动滚动定位至该素材（已在视口内则保持不动）。

#### 5.2 设计师高频看图交互与快捷键

| **快捷键 / 操作**       | **功能说明**                                                                                 |
| ----------------------- | -------------------------------------------------------------------------------------------- |
| `Space` / `Esc`         | 打开或关闭大图预览                                                                           |
| `←` / `→`               | 切换上一张 / 下一张                                                                          |
| 滚轮 / 双击 / `0` / `1` | **以光标为中心缩放（Zoom-to-Cursor）**；双击或按 `0` / `1` 在“适应屏幕”与“100% 原尺寸”间切换 |
| 锁定缩放开关            | 开启后，跨图翻页时保持当前缩放倍率与偏移坐标，用于同尺寸素材的局部细节对比                   |
| `B`                     | 循环切换画布背景底色（**深灰默认 / 棋盘格 / 纯白 / 纯黑**），方便检查透明图白边与抠图边缘    |
| `H`                     | **水平镜像翻转**（纯 CSS `scaleX(-1)` 临时预览，不修改原文件），满足原画与平面构图检查       |
| `1` \~ `5` / `0`        | 不打断看图直接打 1\~5 星标 / 清空星标                                                        |
| `I` / `Delete`          | 呼出或收起右侧悬浮检查器；移至回收站并自动顺延显示下一张                                     |

#### 5.3 底部悬浮操作栏（Floating Bar）规范

* **自动隐身策略**：鼠标静止 **1.5 \~ 2 秒**后自动淡出隐藏，保持画布 100% 纯净；鼠标移动或靠近屏幕底部区域时平滑浮现；提供极小“钉住（Pin）”按钮，支持长按 `Alt` 临时呼出。

* **三段式精简排布（控制在 9\~11 个高频控件，避免遮挡竖版长图）**：

```
[ 左侧：画布与视图 ]             |  [ 中间：高频标注与流转 ]                |  [ 右侧：工作台与扩展 ]
100% ▾  🔒锁缩放  ⇄镜像  ◧底色  |  ★★★★★  🏷标签  📋复制图  ↗外部打开     |  ➕入白板  ⚡插件  ℹ信息
```

* **左侧**：缩放比例点击切换（适应 / 100% / 200%）、锁定缩放开关、水平镜像/旋转、背景底色循环切换。

* **中间**：1\~5 星标快捷点选、快捷打标、**复制图片位图到剪贴板**（`Ctrl+C` 可直接粘贴至 PS/微信/浏览器）、用默认或指定外部软件打开（如 PS 编辑 PSD）及在资源管理器中定位。

* **右侧**：**一键发送到白板（Moodboard）**、插件快捷动作菜单（按当前格式过滤）、呼出/收起右侧悬浮检查器（`I`）。

* **可选胶片条（Filmstrip）**：在悬浮栏正上方提供极细触发条，点击向上展开前后缩略图胶片条用于跨图快速跳转，默认收起不占空间。

#### 5.4 与插件系统的融合

* **`Previewer` 格式预览器接管**：翻到 MP4 视频、3D 模型或字体等插件扩展格式时，主程序继续接管外层容器、`Space`/`Esc` 退出、`←`/`→` 切图、星标与底部基础栏，仅将中间画布区域动态挂载为对应插件的预览组件或隔离 `iframe`。

* **`preview.actions` 悬浮栏动作注入**：允许批处理插件按文件后缀声明动作按钮（如 AI 放大、无损压缩、格式转换），点击后直接将当前 `asset_id` 传给插件进程执行。

## 六、 指令搜索（Omni-Bar 查询语言）规范

以 `字段 + 操作符 + 数值` 的形式替代传统 `width:>2000`，省掉冒号与尖括号的按键成本，适合高频键盘流操作。

### 1. 基础示例

* `W=2000`：搜索当前文件夹及子文件夹内宽度等于 2000px 的图片（`H=1000` 同理为高度）。

* `W+2000`：搜索当前文件夹及子文件夹内宽度大于 2000px 的图片。

* `W-2000`：搜索当前文件夹及子文件夹内宽度小于 2000px 的图片。

* `A/W=2000`：全局搜索，在整个素材库内搜索宽度等于 2000px 的图片。

### 2. 作用域前缀（放在指令最开头，决定搜哪里）

| **前缀**   | **含义**                                   | **示例**          |
| ---------- | ------------------------------------------ | ----------------- |
| *(无前缀)* | **默认**：当前文件夹及所有子文件夹         | `W=2000`          |
| `A/`       | **全局（All）**：整个素材库                | `A/W=2000 H+1000` |
| `./`       | **仅当前层**：只搜当前文件夹，不含子文件夹 | `./W+2000`        |
| `B/`       | **白板（Board）**：搜索白板名称与文字注释  | `B/配色参考`      |

> **容错规则**：`A/W=2000` 和 `A/ W=2000`（带空格）在解析器里均视为全局作用域。

### 3. 操作符（全部单字符，大小写不敏感）

| **符号** | **含义**           | **示例**                          |
| -------- | ------------------ | --------------------------------- |
| `=`      | 等于 / 精确匹配    | `W=2000`、`F=PNG`                 |
| `+`      | 大于（`>`）        | `W+2000`（宽 > 2000）             |
| `-`      | 小于（`<`）        | `W-2000`（宽 < 2000）             |
| `~`      | 区间范围（含边界） | `W=1000~2000` 或简写 `W1000~2000` |
| `!`      | 排除 / 不等于      | `F!GIF`（排除 GIF）、`T!废稿`     |

*(注：因 `-` 用于表示“小于”，**排除逻辑统一用 `!`**，避免与 `W-2000` 冲突。)*

### 4. 常用字段简写

| **字段**  | **含义**           | **支持的值与单位**                            | **示例**                              |
| --------- | ------------------ | --------------------------------------------- | ------------------------------------- |
| `W` / `H` | 宽度 / 高度        | 像素数值（px）                                | `W+2000 H+1000`、`W=1920 H=1080`      |
| `R`       | 宽高比（Ratio）    | 比例或小数；`+1` 横图 / `-1` 竖图 / `=1` 方图 | `R=16:9`、`R+1`、`R-1`                |
| `S`       | 文件大小（Size）   | 支持 `K` / `M` / `G`                          | `S+5M`、`S-500K`                      |
| `F`       | 文件格式（Format） | 后缀名，逗号分隔表示 OR                       | `F=PNG`、`F=PSD,AI`、`F!WEBP`         |
| `T`       | 标签（Tag）        | 标签名，逗号分隔表示 OR                       | `T=赛博朋克`、`T=UI,图标`、`T!已归档` |
| `*`       | 星级评分           | `0` \~ `5`                                    | `*+4`（4星以上）、`*=5`               |
| `C`       | 主色调（Color）    | Hex 色值或预设色名                            | `C=#FF5500`、`C=暖黄`                 |
| `D`       | 导入/修改日期      | 相对天数 `d/w/m` 或绝对日期 `YYYYMMDD`        | `D-7d`、`D+20260101`                  |

* **日期操作符语义规范**：相对天数按“距今天数”理解（`D-7d` = 距今小于 7 天即最近 7 天内，`D+30d` = 超过 30 天前）；绝对日期按时间轴比较（`D+20260101` = 晚于该日期，`D-20260101` = 早于该日期），并在搜索框键入提示中明确展示文字解释。

### 5. 组合与混合查询规则

* **空格 = `AND`（交集）**：未带指令前缀的词自动作为关键词走 FTS5 全文检索（例：`A/W+2000 F=PNG,PSD 详情页`）。

* **双引号 = 强制纯文本**：输入 `"W-2000"` 跳过指令解析，直接按文件名/备注检索。

### 6. 落地实现（已修复多分组与移动目录性能隐患）

核心原则：**前端只负责视觉反馈，词法解析和 SQL 生成全部放在 Rust 引擎中完成**，严禁前端拼 SQL。

#### 6.1 目录层级查询优化：`folders.path` + `asset_folders`（N:M）

> **设计修正**：不在 `assets` 表中冗余 `folder_path`（否则无法支持一图多分组，且移动包含 5 万张图的父目录会触发全量写锁）。改为只在体积很小的 **`folders` 表**维护物化路径 `path`（如 `/f01/f08/`），并用 **`asset_folders(asset_id, folder_id)`** 维护多对多关联：

* **默认搜索（含子目录）**：通过 `folders.path LIKE '/f01/f08/%'` 走 B-Tree 前缀索引极速定位子目录 ID 集合，再关联 `asset_folders`。

* **仅当前层（`./`）**：直接 `WHERE af.folder_id = ?1`。

* **全局搜索（`A/`）**：省略 `asset_folders` 关联。

#### 6.2 Rust 端：Tokenizer -> AST -> 参数化 SQL

```
pub enum Scope {
    CurrentTree, // 默认：当前目录及子目录
    CurrentOnly, // ./
    Global,      // A/
    Board,       // B/
}

pub enum Op { Eq, Gt, Lt, Neq, Range }

pub struct SearchAst {
    pub scope: Scope,
    pub filters: Vec<FilterNode>,        // 结构化条件：W/H/R/S/F/T/*/D
    pub color: Option<LabColor>,         // C= 提取后交给 Rust 内存色卡引擎
    pub keywords: Vec<String>,           // 剩余自由文本，交给 SQLite FTS5
    pub ext_filters: Vec<ExtFilterNode>, // 预留给插件注册的自定义字段（二期开放）
}
```

解析后生成的参数化 SQL 示例（输入 `W+2000 H-1500 F=PNG,JPG 灯光`）：

```
SELECT DISTINCT a.id, a.natural_width, a.natural_height
FROM assets a
JOIN asset_folders af ON a.id = af.asset_id
JOIN folders f ON af.folder_id = f.id
JOIN assets_fts fts ON a.id = fts.asset_id
WHERE f.path LIKE ?1             -- '/f01/f08/%'（走 folders.path 前缀索引）
  AND a.natural_width > ?2       -- 2000
  AND a.natural_height < ?3      -- 1500
  AND a.ext IN (?4, ?5)          -- 'png', 'jpg'
  AND assets_fts MATCH ?6        -- '灯光'
```

#### 6.3 Vue 3 端：可视化胶囊与键入提示

* **实时转胶囊**：用户输入 `A/W+2000` 后敲空格，输入框内渲染为 `[全局]` `[宽 > 2000px]` 可点击删除胶囊，退格键可回退编辑。

* **键入提示**：输入 `W`、`H`、`D`、`A/` 时在搜索框下方展示一行极简语法提示。

### 7. 智能文件夹与指令搜索 AST 统一

* **不单独发明第二套规则引擎**：`smart_folders` 表直接存储一条 **Omni-Bar 指令字符串 + 序列化后的 `SearchAst`**。

* 用户在搜索框输入任意组合条件（如 `A/W+2000 F=PSD *+4`），点击“保存为智能文件夹”即可生成动态视图，与指令搜索能力 100% 互通。

### 8. 插件指令扩展口（Phase 2 开放）

* 一期聚焦原生字段 `W/H/R/S/F/T/*/C/D`；二期在 `SearchAst` 中将无法识别的 `KEY=VAL` 保留为 `ExtFilterNode`，交由插件注册处理（如 AI 绘图插件注册 `P=` / `M=`，摄影 EXIF 插件注册 `ISO` / `LENS`）。

## 七、 白板（Moodboard）数据模型与实现规范

### 1. 核心原则与存储选型

* **核心原则**：白板本质上是轻量场景图（Scene Graph），**只存坐标、样式与素材引用，绝不重复存原图**。

* **存储选型**：主库内用 SQLite 的 `boards` + `board_nodes` + `board_text_fts` 存储，避免单 JSON 文件带来的反向引用缺失、无法全文检索与写放大损坏风险；对外分享时由 Rust 打包导出为 `.mboard`（ZIP：`board.json` + 勾选原图）。

### 2. 统一数据模型（`board_nodes`）

| **字段**          | **类型**      | **说明**                                                           |
| ----------------- | ------------- | ------------------------------------------------------------------ |
| `id`              | `TEXT (PK)`   | 节点唯一 ID（ULID / UUID）                                         |
| `board_id`        | `TEXT (FK)`   | 所属白板 ID                                                        |
| `parent_id`       | `TEXT (NULL)` | **父节点 ID**（`NULL` 表示根画布；填小画板 ID 表示归属该小画板）   |
| `type`            | `TEXT`        | 节点类型：`frame`（小画板）、`image`（图片）、`text`（文字注释）   |
| `asset_id`        | `TEXT (NULL)` | 仅 `image` 类型使用，关联主库 `assets.id`                          |
| `x`, `y`          | `REAL`        | 坐标（**相对 `parent_id` 的局部坐标**）                            |
| `width`, `height` | `REAL`        | 当前在白板上的**显示宽高**                                         |
| `rotation`        | `REAL`        | 旋转角度（默认 `0`）                                               |
| `z_index`         | `TEXT`        | **分数索引字符串**（用于 $O(1)$ 调整图层上下顺序）                 |
| `props_json`      | `TEXT`        | 特有属性 JSON（文字内容、小画板标题/底色、非破坏性归一化裁剪框等） |

#### 2.1 图片分组（小画板 / Frame）：扁平存储 + 局部坐标系

* 小画板本身为 `type = 'frame'`，组内图片将 `parent_id` 设为该小画板 `id`，坐标 `(x, y)` 存相对小画板左上角的偏移量。拖动包含 50 张图的小画板只需更新数据库 **1 行**。

#### 2.2 文字注释（Text / Sticky Note）：直通全文检索

* 存为 `type = 'text'`，支持挂在根画布、小画板或图片节点下；正文与小画板标题同步写入 `board_text_fts`（FTS5），支持主搜索框 `B/` 直接检索定位。

#### 2.3 图片对齐（Align / Distribute）：只存结果，不存约束

* 对齐与等距分布为一次性几何变换。跨小画板混合选中对齐时，前端必须先将所有选中节点换算为 **世界坐标（World Coordinates）** 算出目标位置，再各自转换回它们的 **局部坐标（Local Coordinates）** 写回数据库。

#### 2.4 图片规格化（PureRef 风格）：分离原始尺寸与显示尺寸

设图片原始宽高比 $r = \frac{naturalW}{naturalH}$，非破坏性修改节点 `(width, height)`：

* **统一宽度**（目标宽 $W$）：$w = W,\; h = W / r$

* **统一高度**（目标高 $H$）：$h = H,\; w = H \times r$

* **统一面积**（目标面积 $A$，视觉重量均衡）：

  $$
  w = \sqrt{A \times r}, \quad h = \sqrt{\frac{A}{r}}
  $$

* **统一缩放**（目标倍率 $s$）：$w = naturalW \times s,\; h = naturalH \times s$

### 3. 工程细节要求

1. **增量防抖保存**：拖拽/缩放 60fps 走前端内存渲染，仅在 `pointerup` 或文字输入停止 300ms 后将脏节点打包成单个 SQLite 事务写入。

2. **分数索引（Fractional Indexing）**：`z_index` 采用字典序分数索引（如 `'a0'`, `'a0V'`, `'a1'`），置顶/置底/插入仅改 1 行。

3. **Patch 撤销栈与原图删除兜底**：批量对齐/规格化打包为单个 `BatchUpdateCommand` 支持一键 `Ctrl+Z`；主库删原图时，白板节点保留原位并降级为占位符（“原素材已移除，点击替换或移除”）。

### 4. 数据结构与空间层级速查

#### 4.1 SQLite 表结构关系（ER 视图）

```
+-----------------------+          +----------------------------------+
|        boards         |          |           board_nodes            |
|     (白板元信息表)      | 1      N |          (统一节点表)             |
+-----------------------+--------->+----------------------------------+
| PK  id                |          | PK  id                           |
|     name              |          | FK  board_id                     |
|     folder_id         |          | FK  parent_id (自关联，NULL为根)   |--+
|     viewport_x / y    |          |     type (frame / image / text)  |  | 自关联 1:N
|     viewport_zoom     |          | FK  asset_id (仅 image 使用)      |<-+ (构成小画板分组)
|     thumb_path        |          |     x, y (相对 parent 的局部坐标)  |
+-----------------------+          |     width, height, rotation      |
                                   |     z_index (分数索引字符串)       |
                                   |     props_json (特有属性/样式)     |
                                   +----------------------------------+
                                      | N                        | 1
                                      | (轻量引用 & 反向查询)      | (同步文本与标题)
                                      v 1                        v 1
                           +--------------------+    +--------------------+
                           |       assets       |    |   board_text_fts   |
                           |    (主库素材表)      |    |   (FTS5 全文索引)   |
                           +--------------------+    +--------------------+
                           | PK  id             |    |     node_id        |
                           |     file_hash      |    |     board_id       |
                           |     natural_width  |    |     content        |
                           |     natural_height |    +--------------------+
                           |     rel_path       |
                           |     thumb_path     |
                           +--------------------+
```

#### 4.2 画布局部坐标系层级与换算

```
root_canvas (根画布 / 世界坐标系，原点 (0, 0))
├── [frame_1] 小画板 Frame A (parent_id: NULL, 坐标: (120, 80), 尺寸: 600×420)
│   ├── [img_in_frame]  组内图片 1 (局部: (24, 56)  -> 世界: (144, 136))
│   └── [note_in_frame] 文字注释   (局部: (320, 56) -> 世界: (440, 136))
└── [img_root] 游离图片 2 (parent_id: NULL, 坐标: (800, 120))

拖入小画板: child.parent_id = frame.id;  child.x = imageWorldX - frameWorldX
拖出小画板: child.parent_id = NULL;      child.x = frameWorldX + child.x
```

## 八、 跨端同步架构与分阶段落地规范

### 1. 核心原则：三层数据分离

跨端同步严禁将所有文件混在同一个目录里粗暴同步，必须按数据特性拆分为三层独立处理：

* **元数据（SQLite：标签、文件夹、白板节点、评分）**：体积极小但高频随机修改，**绝不直接同步本地 `.db` 文件**，改为按设备隔离的增量操作日志（OpLog）合并。

* **原始素材（图片 / PSD / 视频）**：体积巨大但属于只写一次的不可变文件，采用内容寻址存储（CAS）按哈希去重同步，并支持按需下载。

* **派生缓存（FTS5 全文索引、向量索引）**：完全可由本地重建，不同步；WebP 缩略图可选择性同步至远端，用于笔记本等瘦客户端离线预览。

### 2. 目标架构：`Apache OpenDAL` + 无服务端增量同步（OpLog + CAS）

无需自建中心服务器，通过将**存储介质**与**同步协议**解耦，把 WebDAV、NAS（SMB）、S3（Cloudflare R2 / 阿里云 OSS / MinIO）甚至本地同步盘统一变为高可靠、防损坏的同步后端。

#### 2.1 远端存储目录结构

```
remote-sync-root/
├── oplogs/
│   ├── device_win_01/
│   │   ├── 1763800001_0001.jsonl.zst    # 设备 A 追加的不可变增量日志
│   │   └── 1763800300_0002.jsonl.zst
│   └── device_mac_02/
│       └── 1763800150_0001.jsonl.zst    # 设备 B 独立目录，永不互相覆盖
├── snapshots/
│   └── checkpoint_20261122.db.zst       # 定期压缩快照（加速新设备首次接入）
├── thumbs/
│   └── a3/f9/a3f9...webp                # 轻量 WebP 缩略图（支撑瘦客户端模式）
└── blobs/
    └── a3/f9/a3f9...psd                 # 原图按 BLAKE3 哈希存放（CAS，天然去重）
```

#### 2.2 四大核心机制

1. **本地独立运行 SQLite WAL**
   每台设备只在本地磁盘维护独立的 `miaopic.db`（开启 WAL 模式保证本地读写性能），不将 `.db`、`.db-wal`、`.db-shm` 暴露给网盘或远端同步。

2. **按设备隔离的追加日志（Append-only OpLog）与 LWW 合并**

   * 每次修改标签、文件夹或白板节点时，Rust 在提交本地 SQLite 事务的同时，追加一条带 **HLC（混合逻辑时钟）时间戳** 的变更记录，定时打包压缩上传至 `oplogs/{device_id}/`。

   * 因各设备只写各自目录，彻底消除文件级覆盖冲突；拉取其他设备日志后，Rust 按字段级 LWW（Last-Write-Wins，最后写入胜出）合并入本地 SQLite（例如 A 端改星级、B 端改备注，同步后两者同时保留）。

   * 客户端定期生成快照压缩（Checkpoint Snapshot），新设备接入时仅需拉取最新快照 + 少量增量日志，无需重放历史全量记录。

3. **内容寻址存储（CAS）与瘦客户端按需加载**

   * 复用媒体管线的 BLAKE3 哈希，原图按两级哈希目录存放在远端 `blobs/`，文件不可变、天然去重且支持断点续传。

   * **瘦客户端模式**：台式机或 NAS 保存全量原图；硬盘空间有限的笔记本仅同步 **OpLog 元数据 + WebP 缩略图**（10 万张图约 3 GB），即可 60fps 浏览、指令搜图与排白板；仅在双击看原图或拖出至外部软件时，按需从远端拉取原图并缓存。

4. **统一传输层（`Apache OpenDAL`）**

   * 在 Rust 引擎内通过纯 Rust 异步库 `OpenDAL` 封装统一读写接口，一套代码原生支持 WebDAV、S3 兼容对象存储、本地/SMB 挂载目录及主流云盘协议。

### 3. 分阶段落地策略与模式边界

| **阶段**                  | **同步方案**                | **核心实现与防呆策略**                                                                                                                                                                                                                                      |
| ------------------------- | --------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Phase 1（MVP 兜底）**   | **网盘/NAS 安全同步改良版** | 暂不写增量合并引擎，通过 3 项低成本防呆措施保障托管库安全：① 库内路径强制相对路径；② 打开库时写入 `.lock` 互斥锁文件（检测到多端并发打开时提示“只读打开”或“强制接管”）；③ 退出软件或空闲超 1 分钟自动执行 `PRAGMA wal_checkpoint(TRUNCATE)` 将 WAL 刷回主库 |
| **Phase 2（核心差异化）** | **OpenDAL + OpLog + CAS**   | 上线无服务端增量同步引擎（可作为官方核心插件形态接入），支持多端并发编辑自动合并、WebDAV/S3/NAS 原生直连与瘦客户端原图按需下载                                                                                                                              |

> **模式边界说明**：跨端同步仅面向**托管库模式**；**本地索引模式**因原图散落于各设备自有本地目录，专注单机高速索引与管理，不强行做跨端原图同步。

## 九、 核心功能模块与开发条目（WBS）

### 模块 1：基础工程与跨端基建

* \[ \] 搭建 pnpm Monorepo 工程，打通 `electron-vite` 与 `@napi-rs/cli` 本地联动热更新。

* \[ \] 配置 Rust 工具链与 `crates/core-engine` 基础模板，验证同步/异步（`AsyncTask` / `tokio`）方法导出至 Node.js。

* \[ \] 配置 GitHub Actions 自动化构建流水线（编译目标平台 `.node` 产物与 `electron-builder` `asarUnpack` 打包配置）。

* \[ \] 建立统一日志系统（主进程 + 渲染进程 + Rust 层错误聚合）与崩溃上报机制仅本地日志。

### 模块 2：Rust 原生核心引擎（`core-engine`）

* **存储、数据库与本地索引安全层**

  * \[ \] 设计核心 SQLite 表结构：`library_roots`（本地挂载根目录与卷标识）、`assets`（基础信息、相对路径、宽高、色彩模式/位深、哈希、1\~5 星评分、文本备注、`is_offline` 离线状态）、`folders`（含物化路径 `path`）、`asset_folders`（N:M 多分组关联表）、`tags`、`asset_colors`、`smart_folders`（存指令/AST）、`plugin_kv`（插件独立配置存储）。

  * \[ \] 接入 SQLite **FTS5** 全文检索与中文分词（如 `jieba-rs`），支持文件名、备注、标签拼音/中文混合检索。

  * \[ \] 抽象 `StorageProvider` 接口，实现**托管库模式**（相对路径）与**本地索引模式**（`notify` 监听活跃目录 + 启动增量 `mtime` 比对）。

  * \[ \] 实现**本地索引安全边界**：

    * \[ \] 区分删除语义：明确区分“仅移出图库索引”与“移入系统回收站”，严禁默认物理删除原文件。

    * \[ \] 外接盘 / NAS 离线保护：启动扫盘发现根卷未挂载时标记 `is_offline = 1`，绝不误删元数据与白板引用；支持一键**根目录重定位（Relocate Root）**。

  * \[ \] 实现**数据库与缩略图缓存目录分离**：允许将 SQLite 库与 WebP 缩略图缓存放在本地 SSD，原始大图库留在机械硬盘 / NAS，浏览阶段不唤醒机械硬盘。

  * \[ \] 实现数据库版本迁移机制（Migration）与自动定时备份策略。

* **媒体处理与色彩管理管线**

  * \[ \] 基于 `image` + `fast_image_resize` + `webp` 实现多线程（`rayon`）异步缩略图生成队列，配合 `resvg` 处理 SVG。

  * \[ \] 接入 **ICC 色彩管理（`lcms2` / `qcms`）**：解析原图色彩空间（CMYK / Adobe RGB / Display P3），统一正确转换至 sRGB 输出缩略图，避免 PSD/TIFF 反色与色偏。

  * \[ \] 落地 **PSD**（复合预览 + CMYK 色彩还原 + 尺寸/DPI/图层树基础解析）与 **相机 RAW**（`LibRaw` / `rawloader` 完整显影解码）的缩略图与元数据解析管线（MP4 视频交由首期官方格式插件实现）。

  * \[ \] 实现 **高清预览按需生成与 SSD 临时 LRU 缓存**：支撑 `asset-preview://` 协议，对 PSD / CMYK TIFF / 相机 RAW 按需输出高分辨率 sRGB 预览图并按容量上限自动淘汰旧缓存。

  * \[ \] 设计缩略图两级哈希分片目录结构（如 `cache/a3/f9/hash.webp`），避免单目录碎文件 IO 退化。

  * \[ \] 实现图片指纹/哈希去重检测（完全重复 MD5/BLAKE3 + 感知哈希 pHash 相似图去重）。

  * \[ \] 基于 `kmeans_colors` + `palette` 提取前 5\~8 个主色调并转换至 **CIELAB 色彩空间**入库；实现 Rust 内存级主色调索引与多线程 $\Delta E$ 色差排序（百万级低于 20 ms）。

  * \[ \] 预留 `sqlite-vec` 向量存储表与接口（为本地 CLIP 语义搜图 / 以图搜图插件铺路）。

* **指令搜索与智能文件夹引擎**

  * \[ \] 实现 Omni-Bar 指令的 Tokenizer + AST Builder（`Scope` / `Op` / `FilterNode` / `ExtFilterNode` / `keywords`），一期落地原生字段 `W/H/R/S/F/T/*/C/D`。

  * \[ \] 基于 `folders.path` + `asset_folders` 动态拼装**参数化预编译 SQL**；`C=` 走内存色卡引擎，自由文本走 FTS5 `MATCH`。

  * \[ \] 实现双引号纯文本转义、`A/ W=` 空格容错、非法指令降级为关键词等容错策略。

  * \[ \] 将 `smart_folders` 与 `SearchAst` 统一，支持保存任意指令查询为智能文件夹。

* **白板（Moodboard）存储层**

  * \[ \] 落地 `boards`、`board_nodes`、`board_text_fts` 三张表与迁移脚本。

  * \[ \] 实现增量落库接口（单 SQLite 事务批量更新脏节点）、分数索引 `z_index` 重排、删除前反向引用查询与 `.mboard` ZIP 导出打包。

* **跨端同步引擎（托管库专属，分阶段落地，见「八、跨端同步架构」）**

  * \[ \] **\[Phase 1 兜底\]** 托管库内 `assets.rel_path` 强制存储相对路径；实现打开库 `.lock` 互斥锁检测（支持只读打开/强制接管）与退出/空闲 1 分钟自动执行 `PRAGMA wal_checkpoint(TRUNCATE)`。

  * \[ \] **\[Phase 2 增量同步\]** 集成 `Apache OpenDAL` 异步传输层，打通 WebDAV、S3 兼容对象存储（R2 / OSS / MinIO）与 SMB/本地挂载目录配置。

  * \[ \] **\[Phase 2 增量同步\]** 实现按设备隔离的 Append-only OpLog 生成器（带 HLC 混合逻辑时钟、`.jsonl.zst` 定时批量打包）与基于字段级 LWW 的本地 SQLite 合并引擎。

  * \[ \] **\[Phase 2 增量同步\]** 实现定期 Checkpoint 快照压缩机制与新设备快速冷启动拉取流程。

  * \[ \] **\[Phase 2 增量同步\]** 实现基于 BLAKE3 哈希的 CAS 原图/缩略图远端去重上传，以及瘦客户端模式（仅同步元数据 + WebP 缩略图，双击预览或拖出外部软件时按需拉取原图）。

### 模块 3：Electron 主进程与通信层

* \[ \] 注册自定义本地流式协议（`asset-thumb://`、`asset-preview://` 与 `asset-raw://`），前端零序列化开销读取缩略图、非原生格式高清 sRGB 预览流与原图，画廊、大图预览与白板统一复用。

* \[ \] 建立类型安全的 IPC 通信封装层（开启 `contextIsolation`、关闭 `nodeIntegration`）。

* \[ \] 实现多库管理（新建库、切换库、迁移配置）与系统级能力（全局快捷键、系统托盘）。

* \[ \] 实现**桌面端高频交互闭环**：

  * \[ \] **向外部软件拖出原图**：基于 `webContents.startDrag` 支持将素材直接拖入 Photoshop、ComfyUI、微信或浏览器。

  * \[ \] **剪贴板双向流转**：支持 `Ctrl+V` 直接粘贴截图/网页图片自动入库，以及大图预览中 `Ctrl+C` 复制位图数据到系统剪贴板。

  * \[ \] **外部软件唤起与文件定位**：支持调用系统默认或指定软件（如 Photoshop）打开原图、在资源管理器中定位文件。

  * \[ \] **Windows 11 原生体验适配**：启用 `titleBarOverlay` 支持 Snap Layouts 分屏贴靠；适配 125% / 150% / 200% 高分屏 DPI；Rust 侧开启 Windows 超长路径（>260 字符）兼容。

* \[ \] 启动本地轻量 HTTP / WebSocket 服务（带 Token 鉴权），对接浏览器采集扩展。

### 模块 4：Vue 3 前端交互与高性能渲染

* **视觉基线与主布局**

  * \[ \] 接入 `shadcn-vue` + Tailwind CSS，落地 0 饱和度中性灰 Token（主强调色 `#3B82F6`）、紧凑字号、`user-select: none`、`tabular-nums`、`checkerboard-bg` 与自定义滚动条。

  * \[ \] 落地 `paneforge` 左导航 + 全屏画廊双栏、顶部 Omni-Bar 指令胶囊、底部悬浮 Dock（含多选自动变形上下文操作条）、右侧按需滑出悬浮检查器（快捷键 `I`）。

  * \[ \] 落实卡片选中态 `ring` 零抖动、检查器 `grid-cols-[72px_1fr]` 双列键值与 `data-selectable="true"`。

* **高性能网格与虚拟瀑布流**

  * \[ \] 使用 `shallowRef` 管理素材列表，严禁 Vue 深度 Proxy 代理十万级数组。

  * \[ \] Rust 侧计算排版坐标并通过 `ArrayBuffer` 传回前端，使用 `Float32Array` / `Uint32Array` 维护布局骨架。

  * \[ \] 实现支持 **虚拟高度缩放（Scroll Scaling）** 的 60fps 虚拟瀑布流/等高网格/等宽网格，突破 Chromium 1,677 万像素 CSS 高度限制。

* **滚动定位确定性硬性规范（5 条必须全部落实，杜绝滚动错乱）**

  * \[ \] **确定性排版**：所有卡片 `(x, y, w, h)` 由 Rust 一次性算死，卡片底栏锁死固定像素高度（如 `height: 36px` + 单行省略），严禁前端渲染后再测量 DOM 高度。

  * \[ \] **缺失宽高比固定占位**：无尺寸素材按 `1:1` 占位并锁死容器宽高比（`object-fit: contain`），严禁 `<img>` 加载后反向撑开 DOM。

  * \[ \] **禁用浏览器原生滚动锚定**：虚拟滚动容器强制设置 `overflow-anchor: none;`。

  * \[ \] **子文件夹区与素材骨架原子化下发**：同一帧完成顶部子文件夹高度与下方瀑布流偏移量计算，不做分批流式追加。

  * \[ \] **缓存与原图分离**：支持 SSD 存 SQLite + WebP 缓存、机械硬盘 / NAS 存原图。

* **素材组织与标注交互**

  * \[ \] 左侧导航：多级文件夹树（支持拖拽归类与一图多分组）、智能文件夹、标签管理与未分类/回收站视图。

  * \[ \] 图片标注与目录级筛选：单/多选 **1\~5 星标**、**多标签标注**（AND/OR 组合筛选）、**自由文本备注**（入 FTS5），目录递归筛选统一由 Rust 基于 `folders.path` 一次查出。

  * \[ \] 批量操作：橡皮筋框选、多图并排对比、批量打标、批量移动、批量重命名与导出。

* **沉浸式大图预览（Lightbox）与底部悬浮栏（见「五、5」）**

  * \[ \] 0ms 无缝出图与预加载：先渲染 `asset-thumb://` 占位，`img.decode()` 完成后同帧替换为 `asset-raw://` 或 `asset-preview://`；支持 `N-1` / `N+1` 预加载、连按 `←` / `→` 120\~150ms 防抖与 `AbortController` 请求取消。

  * \[ \] 退出滚动同步：`Space` / `Esc` 退出预览时同步画廊选中态，并将目标素材平滑滚动至视口内。

  * \[ \] 设计师看图交互：以光标为中心缩放（Zoom-to-Cursor）、双击/`0`/`1` 切换适应与 100%、锁定缩放跨图对比、背景底色循环切换（`B`）、水平镜像翻转（`H`）、键盘快捷打星（`1~5`/`0`）与删图自动顺延下一张。

  * \[ \] 底部三段式自动隐身悬浮栏：静止 1.5\~2s 淡出、移入/Pin/`Alt` 显示，集成视图控制、高频标注与流转（含复制位图、外部打开）、一键入白板、插件动作菜单、检查器开关及可选向上展开的缩略图胶片条（Filmstrip）。

* **白板（Moodboard）画布（一期 MVP 同步上线）**

  * \[ \] 自由画布（60fps 内存渲染）、Frame 小画板拖入/拖出局部坐标换算、文字注释与 `board_text_fts` 同步跳转。

  * \[ \] 跨小画板对齐/等距分布（世界坐标算完转回局部坐标）、PureRef 四种规格化模式、Patch 撤销栈与原图缺失占位符。

### 模块 5：插件系统架构与 SDK（`plugin-sdk`）

* **插件运行时、安全隔离与持久化**

  * \[ \] 制定声明式 `manifest.json` 规范：包含 ID、版本、**`apiVersion` / `minAppVersion` 版本兼容契约**、权限声明、`activationEvents`、入口文件与扩展点配置。

  * \[ \] 实现主进程插件管理器：启动仅扫描 Manifest，按需在独立 **`utilityProcess`** 中加载，支持崩溃捕获、超时熔断与自动重启，严禁插件直连 SQLite。

  * \[ \] 建立 JSON-RPC / `MessagePort` 通信桥与权限校验拦截器。

  * \[ \] 提供**插件独立配置存储（Plugin KV Store）**（隔离存取 API Key 与用户偏好），并实现**插件卸载清理钩子**（清理注册的搜索字段与自定义元数据，防止孤儿数据）。

* **五类标准扩展点与契约**

  * \[ \] **格式扩展（Format / Previewer）**：支持注册新后缀缩略图回调，并在大图预览中接管中间画布区域（外层保留主程序翻图、退出与基础悬浮栏）。

  * \[ \] **采集器（Importer）**、**批处理动作（Action / Tool，含 `preview.actions` 悬浮栏按格式注入按钮）**、**UI 面板（Inspector / View）**、**生命周期钩子（Hooks）**。

  * \[ \] 写入 CSS 变量视觉契约与 `SearchAst` 自定义搜索字段契约（二期开放 `P=` / `M=` / `ISO` / `LENS` 等）。

* **官方验证插件**

  * \[ \] 官方插件 1：**EXIF / 生成参数面板**（相机参数 + AI 绘图 PNG Info / ComfyUI Workflow）。

  * \[ \] 官方插件 2：**浏览器采集扩展**（Chrome / Edge 右键、拖拽、整页抓图与截图保存）。

  * \[ \] 官方插件 3：**批量图片压缩与格式转换**（调用底层 Rust WebP/AVIF/JPG 能力）。

  * \[ \] 官方插件（格式扩展）：**MP4 视频解码与缩略图插件**（首期随包提供，将视频解码与主引擎解耦）。

  * \[ \] 官方插件 4： Eagle .library 导入。

### 模块 6：测试、压测与发布

* \[ \] Rust 引擎单元测试：数据库事务、多分组目录移动、色彩管理（CMYK PSD 缩略图与 `asset-preview://` 还原）、WAL 同步锁、本地索引离线卷防误删。

* \[ \] 指令搜索单元测试：作用域前缀、五种操作符、日期语义（`YYYYMMDD` 与相对天数）、双引号转义、非法输入降级、`A/ W=` 空格容错。

* \[ \] 白板几何与落库测试：拖入/拖出坐标换算、跨小画板对齐、四种规格化公式、脏节点事务、分数索引重排。

* \[ \] 跨端同步引擎测试（Phase 2）：多设备并发 OpLog 生成、HLC + 字段级 LWW 合并收敛、Checkpoint 快照冷启动、CAS 去重与瘦客户端按需拉取。

* \[ \] 自动化规模压测：生成 **10 万 / 50 万 / 100 万张**模拟库，验证导入耗时、内存峰值、滚动帧率、高速连按翻图流畅度与检索延迟。

* \[ \] 编写插件开发者文档、API Reference 与 `create-miaopic-plugin` CLI 脚手架。

* \[ \] 发布与更新流程：不签名，通过 GitHub Releases 发布安装包并接入自动更新检查。

## 十、 分阶段里程碑与排期表

| **阶段**                        | **阶段目标**                         | **核心交付物**                                                                                                                                                                                                                   | **预计工期** | **计划起止时间** | **负责人** |
| ------------------------------- | ------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------ | ---------------- | ---------- |
| **Phase 0：技术验证（PoC）**    | 跑通核心跨层链路，消除架构风险       | `electron-vite` + Rust NAPI-RS 异步缩略图（含 CMYK/PSD 验证）+ 自定义协议出图 + 1 万张图确定性虚拟滚动 Demo                                                                                                                      | 无           | 无               | 无         |
| **Phase 1：MVP 核心闭环**       | 具备基础可用的本地素材管理与白板能力 | SQLite 建库（含多分组/离线卷保护）、托管/索引双模式、悬浮双栏 UI 基线、Omni-Bar 原生指令搜索、智能文件夹、60fps 瀑布流、**沉浸式大图预览与底部悬浮栏**、**白板（Moodboard）**、**托管库 `.lock` + WAL 自动 Checkpoint 同步兜底** | 无           | 无               | 无         |
| **Phase 2：插件架构与跨端同步** | 插件生态与无服务端同步能力正式上线   | `utilityProcess` 沙箱、Manifest 懒加载、5 类扩展点 SDK（含 `Previewer` / `preview.actions`）、官方验证插件（含 MP4 插件）、色彩内存检索、**`Apache OpenDAL` + `OpLog + CAS` 无服务端增量同步与瘦客户端按需加载**                 | 无           | 无               | 无         |
| **Phase 3：压测、生态与发布**   | 达到十万/百万级稳定标准并正式发布    | 50 万\~100 万张图压测达标、插件市场/CLI 工具、Eagle 库迁移插件、多端并发同步压测、GitHub Releases 自动更新                                                                                                                       | 无           | 无               | 无         |

## 十一、 关键技术风险与应对预案

| **风险项**                              | **触发条件与影响**                                                               | **应对方案**                                                                                                                                                 |
| --------------------------------------- | -------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Chromium CSS 高度红线**               | 瀑布流超过约 35 万\~40 万张图时，DOM 容器突破 1,677 万像素导致滚动条失效         | 一期虚拟滚动组件内置**虚拟高度比例缩放**，将真实容器高度锁定在安全阈值内                                                                                     |
| **前端大数组 GC 卡顿**                  | 直接将数十万条素材对象放进 Vue 响应式状态导致内存暴涨与掉帧                      | 强制采用 `shallowRef` + Rust `ArrayBuffer` (`Float32Array` / `Uint32Array`) 骨架，视口内按需水合详情                                                         |
| **滚动位置错乱**                        | 前端渲染后回测高度、图片异步撑开容器、原生锚定介入，导致滚动条跳动               | 严格执行模块 4「滚动定位确定性硬性规范」5 条（Rust 算死坐标、固定底栏、1:1 占位锁死、`overflow-anchor: none`）                                               |
| **机械硬盘连翻堵塞与 PSD/RAW 预览黑屏** | 看图连按 `←`/`→` 触发大量原图随机寻道卡死；Chromium 无法直接渲染 PSD/RAW/CMYK 图 | 缩略图 0ms 占位 + `img.decode()` 无缝替换；高清请求 120\~150ms 防抖并 `AbortController` 取消；非原生格式走 `asset-preview://` 转 sRGB 并进 SSD 临时 LRU 缓存 |
| **网盘直同步致 SQLite WAL 损坏**        | 第三方网盘无法保证 `.db` / `.db-wal` / `.db-shm` 原子同步，多端打开致毁库        | Phase 1 采用相对路径 + `.lock` 互斥锁 + 退出/空闲 `wal_checkpoint(TRUNCATE)` 兜底；Phase 2 彻底改为不同步 `.db`，走按设备隔离的 OpLog 增量合并               |
| **多端并发编辑冲突与大库同步慢**        | 多台设备同时改标签/排白板产生覆盖，或笔记本硬盘装不下全量原图                    | OpLog 按 `{device_id}` 目录物理隔离，合并采用 HLC + 字段级 LWW；原图走 BLAKE3 CAS 去重并支持瘦客户端按需拉取                                                 |
| **CMYK / 广色域缩略图反色**             | 电商 PSD / 摄影 TIFF 含 CMYK 或 P3 配置，直接解码导致严重色偏                    | 媒体管线接入 `lcms2` / `qcms` 色彩管理，缩略图统一转 sRGB，库内记录原图色彩模式                                                                              |
| **外接盘 / NAS 离线误删元数据**         | 移动硬盘未插或 NAS 断连时，增量扫盘误以为原文件已删除而清空标签与白板            | 维护 `library_roots` 卷表，离线卷仅标 `is_offline = 1` 不删元数据，支持一键重定位根目录                                                                      |
| **多格式解码库体积与编译复杂度**        | 静态链接 `LibRaw` 或引入视频解码库导致安装包体积膨胀、跨平台编译易失败           | 项目已采用 `GPL-3.0` 规避协议冲突；MP4 视频解耦为首期官方格式插件；Rust 原生依赖通过 GitHub Actions 矩阵构建统一静态产出                                     |
| **跨平台 Rust 原生编译失败**            | macOS/Windows 依赖系统动态库导致用户端无法加载 `.node`                           | 核心 Crate（如 `rusqlite`、图像编解码）开启纯 Rust 或静态链接（`bundled`），禁止依赖非标准系统环境库                                                         |
| **第三方插件崩溃或破坏数据**            | 劣质插件死循环、内存泄漏、误写数据库或卸载后残留孤儿数据                         | 运行在独立 `utilityProcess` 沙箱，超时熔断与自动重启；SQLite 写权限独占；提供 `plugin_kv` 与卸载清理钩子                                                     |
| **本地索引模式丢文件事件**              | 监听目录包含超 50 万文件导致 OS 监听缓冲区溢出                                   | 超过阈值自动切换为“启动时 Rust 并行快速扫描 `mtime` + 仅对当前活跃目录开启实时监听”                                                                          |
| **白板写放大 / 掉帧 / 悬空引用**        | 单 JSON 重写损坏、60fps 写库、整数 `z_index` 全表改写、删原图现空洞              | `board_nodes` 行级存储 + `pointerup`/300ms 脏节点单事务 + 分数索引 + 原图删除占位符兜底                                                                      |
| **指令语法歧义与 SQL 注入**             | `-` 歧义、日期正负号反转、前端拼 SQL 或目录移动引发全表更新                      | 排除统一用 `!`、双引号转纯文本、明确 `YYYYMMDD` 与相对天数规则；Rust 参数化预编译 SQL；`folders.path` + `asset_folders`                                      |
| **非中性灰背景干扰色彩判断**            | 沿用 `slate` / `zinc` 等带蓝调灰阶导致设计师误判图片真实色偏                     | UI 灰阶全部采用 0 饱和度中性灰（`#121212` / `#181818` / `#202020`），写入插件 CSS 变量契约                                                                   |

## 十二、 立项已确认决策清单

1. **首期重点适配的垂直工作流**：深度支持 PSD（复合预览 + CMYK 色彩还原 + 尺寸/DPI/图层树基础解析）。

2. **跨设备同步方案**：仅面向托管库，采用分阶段路线——Phase 1 通过相对路径 + `.lock` 锁文件 + 退出/空闲自动 `wal_checkpoint(TRUNCATE)` 兜底网盘/NAS 同步；Phase 2 上线基于 `Apache OpenDAL` + `OpLog + CAS` 的无服务端增量同步与瘦客户端按需加载（本地索引模式专注单机管理）。

3. **竞品数据迁移需求**：提供“一键导入 Eagle `.library` 素材库”的官方迁移插件。

4. **AI 能力定位**：预留 `sqlite-vec` 接口由插件实现 / 二期内置本地 ONNX/CLIP 语义搜图。

5. **插件分发方式**：本地加载 zip/目录 + GitHub Registry 清单拉取。

6. **最低运行硬件配置要求**：Windows 10/11 64位，8GB 内存，SSD。

7. **UI 组件库与布局基线**：`shadcn-vue` + `paneforge` + Tailwind CSS；可折叠双栏 + 底部悬浮 Dock + 按需悬浮检查器；主强调色 `#3B82F6`。

8. **白板（Moodboard）归属阶段**：一期 MVP 同步上线。

9. **指令搜索的落地节奏与字段面**：一期先做原生字段 `W/H/R/S/F/T/*/C/D`（日期格式 `YYYYMMDD`）；二期开放插件自定义字段扩展。

10. **开源许可证**：`GPL-3.0`。

11. **特殊格式解码路线**：MP4 视频交由首期官方格式插件实现；相机 RAW 引入 `LibRaw` / `rawloader` 完整显影解码；SVG 使用 `resvg`。