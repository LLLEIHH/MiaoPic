# Monolith Glass（亮室浮境 / 暗房浮境）双主题 UI 设计语言规范 · AI 改稿专用

> **文档定位**：本规范专为 **Qt 6 Quick (QML) + Rust** 桌面端图片/素材管理器编写，是 **AI 编程助手（Cursor / Claude / Gemini）构建、重构与验收浅色/深色双主题 UI 的唯一真理源（Single Source of Truth）**。
> **核心理念**：同一套 **16:9 宽屏架构（48px 导轨 + 184px 常驻紧凑抽屉 + ~88% 主画布）**、同一套 **分层圆角与高穿透磨砂 HUD**，仅通过切换语义化 Design Tokens，即可在 **亮室浮境（Daylight Studio · 浅色默认）** 与 **暗房浮境（Darkroom · 深色专业）** 之间实现 **0 布局抖动、毫秒级热切换**。

---

## 0. AI 执行铁律（Hard Constraints · 改码前必读）

当 AI 基于本文档编写或修改 QML / CSS / 组件代码时，**必须 100% 遵守以下硬性红线**：

### ✅ 必须做到（DO）
1. **严格语义令牌驱动**：所有组件的颜色、描边、阴影、磨砂着色层**必须引用 `Theme.*`（QML）或 `var(--*)`（CSS）**，严禁在业务组件中写死任意 Hex 色值（除固定强调按钮上的纯白文字 `#FFFFFF` 外）。
2. **双主题均保持绝对色彩中性**：
   - **浅色画布绝不用纯白 `#FFFFFF`**，必须使用无色偏中性浅灰 `#EFEFF1`，确保白底 PNG、纯白工业产品图、杂志封面在浅色模式下依然轮廓分明。
   - **深色画布绝不用偏蓝/偏紫暗底**，必须锁死中性暗房灰黑 `#0C0C0E`，避免干扰设计师对图片色彩的真实判断。
3. **双主题差异化层级与光学补偿**：
   - **浅色卡片**靠 `#FFFFFF` 表面 + 极轻环境阴影（`0 1px 3px rgba(0,0,0,0.04)`）+ `rgba(0,0,0,0.06)` 细边浮起；
   - **深色卡片**靠 `#16161A` 表面 + `1px` `rgba(255,255,255,0.07)` 结构描边界定；
   - **浅色磨砂玻璃 HUD** 采用 `rgba(255,255,255,0.78)` + 高饱和 `saturate(170%)` + 顶部 `1px` 纯白内高光 + 轻柔投影；
   - **深色磨砂玻璃 HUD** 采用 `rgba(24,24,29,0.72)` + `saturate(140%)` + 顶部 `rgba(255,255,255,0.08)` 内高光 + 深邃投影。
4. **自适应对比度主强调色**：深色模式使用明快工业焦橙 `#FF5A1F`；浅色模式自动加深 8% 为 **赤陶焦橙 `#E84B12`**（文字态 `#C93D0B`），以满足浅底下的 WCAG AA 文本对比度。
5. **16:9 悬浮穿透架构**：顶部搜索栏（`height: 44px`，距顶/左右 `12px`，`radius: 12px`）与底部 Dock（`height: 46px`，距底 `14px`，`radius: 16px`）必须**悬浮覆盖**在全高滚动缩略图画廊之上（画廊内边距 `pt: 68px, pb: 88px`），滚动时缩略图自然穿透毛玻璃。
6. **双字体与等宽数字对齐**：正文/标题用 `Inter` + 思源黑体/苹方；所有数字、分辨率、体积、纵横比、查询耗时、内存数、区块英文微标题、检索语法词一律使用 `JetBrains Mono` 并开启 `tabular-nums`。

### ❌ 严格禁止（DON'T）
1. **禁止硬编码主题色**：组件内严禁出现 `color: "#141418"`、`color: "#FFFFFF"` 等脱离 `Theme` 单例的硬编码背景/文字色。
2. **禁止切换主题引发重排**：浅色与深色的 `borderWidth`、`radius`、`padding`、`fontSize`、`width` 必须完全一致，按 `T` 键切换主题时绝不能出现 1px 抖动。
3. **禁止将左侧抽屉加宽到 `220px` 以上**：左侧导轨 `48px` + 抽屉默认 `184px`（支持 `168 / 184 / 212px` 三档）是 16:9 宽屏的黄金比例，严禁退化为 Eagle 式宽侧栏。
4. **禁止默认固定右侧属性栏**：右侧检查器必须默认以 **悬浮玻璃 HUD** 覆盖画廊右缘，仅在用户主动点击「图钉」后才切换为推挤布局的固定侧栏。
5. **禁止过度动效与彩虹渐变**：HUD 过渡控制在 `180ms–240ms`（`OutCubic`），严禁弹性果冻回弹与装饰性多色渐变。

---

## 1. 双主题设计令牌对照表（Dual-Theme Design Tokens）

### 1.1 核心表面、玻璃、文字与强调色令牌

| 语义 Token | QML 属性名 (`Theme.*`) | 亮室浅色 · Light (默认) | 暗房深色 · Dark | 设计用途与光学考量 |
| :--- | :--- | :--- | :--- | :--- |
| `bg.stage` | `bgStage` | `#DEDEE4` | `#050507` | 16:9 窗口外围舞台背景 |
| `bg.canvas` | `bgCanvas` | `#EFEFF1` | `#0C0C0E` | **主缩略图画布底色**（浅色拒用纯白，护眼且衬托白底图） |
| `bg.rail` | `bgRail` | `#E6E6EA` | `#111114` | 左侧 `48px` 极窄导轨（比画布略深一阶建立锚点） |
| `glass.drawer` | `glassDrawer` | `rgba(244,244,247,0.80)` | `rgba(18,18,22,0.78)` | 左侧 `184px` 常驻磨砂抽屉（`blur: 22px`） |
| `glass.hud` | `glassHud` | `rgba(255,255,255,0.78)` | `rgba(24,24,29,0.72)` | 顶部搜索栏、底部 Dock、悬浮检查器（`blur: 24px`） |
| `glass.popover` | `glassPopover` | `rgba(255,255,255,0.90)` | `rgba(24,24,30,0.88)` | 语法气泡、下拉菜单、模态弹窗、Toast（更高不透明度保可读） |
| `bg.hudSolid` | `bgHudSolid` | `#F7F7FA` | `#141419` | 图钉固定后的右侧检查器实底 |
| `bg.card` | `bgCard` | `#FFFFFF` | `#16161A` | 素材缩略图卡片容器底 |
| `bg.cardMedia` | `bgCardMedia` | `#E9E9EE` | `#0E0E11` | 卡片内图片占位底（兼作透明 PNG 衬底） |
| `bg.input` | `bgInput` | `rgba(15,15,24,0.045)` | `rgba(0,0,0,0.34)` | 搜索输入框、检查器参数块与标签输入框底 |
| `bg.inputFocus` | `bgInputFocus` | `rgba(255,255,255,0.92)` | `rgba(0,0,0,0.56)` | 输入框聚焦底色（配焦橙边框与 3px 柔和光环） |
| `bg.hover` | `bgHover` | `rgba(15,15,24,0.055)` | `rgba(255,255,255,0.06)` | 列表项/幽灵按钮悬停底 |
| `bg.chip` | `bgChip` | `rgba(15,15,24,0.055)` | `rgba(255,255,255,0.06)` | 标签胶囊、次级按钮、面包屑、排序框底 |
| `bg.badge` | `bgBadge` | `rgba(255,255,255,0.80)` | `rgba(14,14,18,0.72)` | 卡片悬停尺寸角标、勾选框、收藏星标磨砂底（`blur: 12px`） |
| `border.subtle` | `borderSubtle` | `rgba(0,0,0,0.07)` | `rgba(255,255,255,0.07)` | 全局分割线、抽屉/导轨边线、卡片内线 |
| `border.hud` | `borderHud` | `rgba(0,0,0,0.08)` | `rgba(255,255,255,0.09)` | 悬浮磨砂 HUD 1px 外轮廓 |
| `highlight.hud` | `highlightHud` | `rgba(255,255,255,0.95)` | `rgba(255,255,255,0.08)` | 悬浮磨砂 HUD **顶部 1px 内高光线**（玻璃立体感核心） |
| `border.card` | `borderCard` | `rgba(0,0,0,0.06)` | `rgba(255,255,255,0.07)` | 素材卡片默认 1px 外框 |
| `border.strong` | `borderStrong` | `rgba(0,0,0,0.12)` | `rgba(255,255,255,0.14)` | 卡片悬停外框、强分隔 |
| `text.primary` | `textPrimary` | `#141418` | `#F2F2F5` | 主标题、输入文字、关键技术参数值 |
| `text.secondary` | `textSecondary` | `#5A5A66` | `#9898A4` | 导航项、按钮标签、次级正文 |
| `text.muted` | `textMuted` | `#868694` | `#62626E` | 占位符、英文区块头、文件体积/日期辅助信息 |
| `accent.primary` | `accent` | `#E84B12` | `#FF5A1F` | **唯一主强调色**：激活态、多选框、滑块柄、星级、主按钮 |
| `accent.hover` | `accentHover` | `#D13E0A` | `#FF6E3A` | 主强调色悬停态 |
| `accent.soft` | `accentSoft` | `rgba(232,75,18,0.10)` | `rgba(255,90,31,0.16)` | 激活目录行、导轨激活态、耗时胶囊浅底 |
| `accent.ring` | `accentRing` | `rgba(232,75,18,0.35)` | `rgba(255,90,31,0.42)` | 激活软边框、多选外环 |
| `accent.text` | `accentText` | `#C93D0B` | `#FF7D4D` | 搭配 `accent.soft` 使用的高对比焦橙文字 |
| `status.ok` | `statusOk` | `#10B981` | `#34D399` | Rust 引擎健康绿点、成功 Toast |
| `syntax.text` | `syntaxText` | `#0369A1` | `#38BDF8` | 搜索框解析出的格式语法芯片文字 |

### 1.2 统一几何圆角、尺寸与排版（双主题严格共享）

| Token | 数值 | 用途说明 |
| :--- | :--- | :--- |
| `radius.xs` | `6px` | 勾选框、格式小角标、抽屉标签胶囊、快捷键 `<kbd>` |
| `radius.sm` | `7px–8px` | 导轨按钮、抽屉列表项、顶栏工具按钮、搜索输入框、色条 |
| `radius.card` | `10px` | **素材缩略图卡片**、检查器预览框、参数矩阵盒 |
| `radius.search` | `12px` | **顶部悬浮长条搜索 HUD**、下拉气泡、语法弹出层、色相探索条 |
| `radius.inspector` | `14px` | **右侧悬浮玻璃检查器 HUD**、多选批处理 HUD、中等弹窗 |
| `radius.dock` | `16px` | **底部常驻悬浮磨砂 Dock**、Token 对照大弹窗、16:9 窗口外框 |
| `railWidth` | `48px` | 左侧极窄功能导轨固定宽度 |
| `drawerWidth` | `184px` | 左侧常驻紧凑抽屉默认宽度（支持 `168 / 184 / 212px`） |
| `topHudHeight` | `44px` | 顶部悬浮搜索栏高度（外边距 `top:12, left:12, right:12`） |
| `dockHeight` | `46px` | 底部常驻 Dock 高度（距底 `14px`；批处理 HUD 距底 `68px`） |
| `inspectorWidth` | `292px` | 右侧检查器宽度（悬浮态 `top:68, right:12, bottom:14`） |
| `gallerySafe` | `top: 68px` / `bottom: 88px` | 画廊滚动区上下安全内边距，保障穿透毛玻璃与末行完整可见 |
| `galleryGap` | `14px`（7–8列时 `10px`） | 画廊卡片行列间距 |

---

## 2. 16:9 宽屏空间架构蓝图（Spatial Architecture）

在 `1920 × 1080`（16:9）标准桌面下，左侧导轨（`48px`）+ 常驻抽屉（`184px`）合计仅 `232px`（占 `12.1%`），右侧画廊独占 **`87.9%`** 宽屏空间，默认 5 列舒展排布：

```text
|< 48px >|<-- 184px -->|<---------------------------- ~88% 主画廊工作区 ---------------------------->|
+--------+-------------+-----------------------------------------------------------------------------+
|  [◆]   | QUICK VIEW  |  +-----------------------------------------------------------------------+  |
|        |  全部    24 |  | [←][→][全部素材 ×] [ 🔍 W+2000... 0.19ms ⌘K ] [●][☀浅|☾深][16:9][◫] |  | <- 44px 悬浮搜索 HUD (距顶12px)
| |[⊞]   |  未分类   2 |  +-----------------------------------------------------------------------+  |
|  [✦]   |  五星    14 |   - - - - - - - (缩略图滚动时直接从搜索 HUD 下方穿透滑过) - - - - - - - -     |
|  [🎨]  |  最近    10 |   +--------+ +--------+ +--------+ +--------+ +--------+                    |
|  [📥]  |             |   |  Card  | |  Card  | |  Card  | |  Card  | |  Card  |  +--------------+  |
|  [🗑]  | FOLDERS     |   +--------+ +--------+ +--------+ +--------+ +--------+  | INSPECTOR    |  |
|        |  Brand    5 |                                                           | HUD (292px)  |  |
|        |  3D       4 |   +--------+ +--------+ +--------+ +--------+ +--------+  | 悬浮玻璃/图钉 |  |
|        |  UI       4 |   |  Card  | |  Card  | |  Card  | |  Card  | |  Card  |  | 5色条+元数据  |  |
|  ----  |  Industrial |   +--------+ +--------+ +--------+ +--------+ +--------+  |              |  |
|  [◧]B  |  Typography |               +-------------------------------------+     |              |  |
|  [☾]T  |  Packaging  |               | 已选 3 | 全选 | 打标 | 移动 | ★★★★★ | 导出 ×|     |  (默认悬浮,   |  |
|  [</>] | TOP TAGS    |               +-------------------------------------+     |   不挤压列宽) |  |
|  [⚙]   | #矢量 #4K   |          +--------------------------------------------------+               |
|  ●36M  | DAYLIGHT    |          | [瀑布流|网格|等高行] | ──●── 5C | 排序 | 24/24 | 👁 | +--------------+  |
+--------+-------------+----------+------------- 底部常驻悬浮磨砂 Dock (46px, 距底14px) -----------------+
```

---

## 3. 核心组件与双主题交互规格（Component Specs）

### 3.1 左侧双层紧凑导航（48px Rail + 184px Persistent Drawer）
- **48px 极窄导轨（Rail）**：
  - 顶部 `32×32px` 焦橙品牌标（点击一键复位全部筛选）。
  - 5 枚核心导航：`全部素材`、`智能集合 (4K/五星)`、`色相探索`（激活时在画廊顶部展示跨目录色相条）、`未分类`、`回收站`。激活态采用 `accent.soft` 底 + 左侧 `2.5px` 垂直焦橙指示条。
  - 底部实用区：抽屉折叠开关（`B`）、主题一键切换按钮（`T`，浅色显月亮、深色显太阳）、Token 对照按钮、设置气泡（调节抽屉宽度 `168/184/212px` 与快捷键速查）、Rust 低内存指示器（绿点 + `36M`）。
- **184px 常驻紧凑抽屉（Drawer）**：
  - 使用 `glass.drawer` 材质，支持平滑折叠（`width: 184 -> 0, 240ms OutCubic`）。
  - 自上而下：`QUICK VIEW`（全部/未分类/五星精选/最近导入）→ `FOLDERS`（文件夹列表与等宽数量）→ `TOP TAGS`（高频标签胶囊）→ 底部主题/引擎版本状态行（`DAYLIGHT STUDIO` / `DARKROOM MODE` + `QML 6.8`）。

### 3.2 顶部悬浮长条磨砂搜索栏 HUD（Floating Top Search HUD）
- **形态**：`height: 44px`，`radius: 12px`，距离主舞台顶/左/右各 `12px` 悬浮，应用 `surface-hud` 玻璃材质。
- **三段布局**：
  1. **左段**：导航历史后退/前进按钮 + 当前路径面包屑胶囊（点击 `×` 回到全部素材）。
  2. **中段（检索命令行）**：`height: 30px`，`radius: 8px`，聚焦后弹出快捷语法气泡。支持实时 AST 语法解析：
     - 宽度维度：`W+2000`（≥）、`W-1800`（≤）、`W=2048`（精确）
     - 格式筛选：`PNG` / `SVG` / `JPG` / `WEBP` / `PSD`
     - 评分筛选：`S+5` / `5*`
     - 右侧内嵌 Rust 实时检索耗时（`0.19ms`）与 `⌘K` 标。
  3. **右段**：色相快筛按钮 + **浅色 / 深色平滑滑动胶囊**（带位移滑块，点击或按 `T` 切换）+ 16:9 标尺框开关 + Token 对照入口 + 检查器开关（`I`）。

### 3.3 缩略图画廊与双主题卡片视觉规则
- **三种真实排版引擎**：
  - `Masonry`（最短列优先平衡瀑布流，保持原纵横比）；
  - `Grid`（`4:3` 统一规整网格）；
  - `Justified`（逐行等高铺满排版，监听容器宽度变化实时重算）。
- **双主题卡片视觉差异**：
  - **浅色模式**：纯白卡片 `#FFFFFF` 落在 `#EFEFF1` 灰画布上，依赖柔和微阴影与 `rgba(0,0,0,0.06)` 边框脱颖而出，悬停阴影加深至 `0 8px 20px rgba(15,15,20,0.08)` 并上移 `2px`。
  - **深色模式**：暗炭卡片 `#16161A` 落在 `#0C0C0E` 暗房画布上，悬停提亮外框至 `rgba(255,255,255,0.14)`。
  - **卡片悬停磨砂角标（`surface-badge`）**：左上 `20×20px` 多选框、右上快捷五星按钮、左下等宽格式分辨率角标（`PNG · 3840×2160`）。
  - **信息密度切换**：底部 Dock 的眼睛按钮可一键隐藏/显示卡片底部的标题、尺寸体积与 3 色主色圆点。

### 3.4 底部常驻悬浮磨砂 Dock + 多选批处理 HUD
- **常驻 Dock**（`height: 46px`, `radius: 16px`, `bottom: 14px`）：
  - 布局三态切换（瀑布流 / 网格 / 等高行） | 缩放列数滑块（`3C–8C`，16:9 默认 `5C`） | 排序下拉（最新导入/分辨率/评分/名称） | 匹配数/总数统计 | 卡片标题密度开关。
- **多选批处理 HUD**（`bottom: 68px`, `radius: 14px`）：
  - 仅当 `selectedIds.size >= 1` 时平滑弹起在 Dock 正上方，提供：`已选 N` 焦橙徽标、全选、打标、移动文件夹、`1–5` 快捷批设星级、导出与取消。

### 3.5 右侧悬浮玻璃检查器 HUD & 三背景全屏灯箱
- **检查器 HUD**（`width: 292px`, `radius: 14px`）：
  - 支持「悬浮玻璃覆盖」与「图钉固定贴边」双模式切换。
  - 内容包含：预览窗（点击进灯箱）、内联可编辑标题、**5 色交互主色调条**（悬停展开显 `#HEX`，点击复制）、星级评定、所属文件夹下拉、实时增删标签、`2×2` Mono 元数据矩阵（`DIMENSIONS` / `ASPECT RATIO` / `FORMAT & SIZE` / `COLOR PROFILE` / `ADDED DATE`）。
- **全屏灯箱预览**（双击卡片或按 `Space`）：
  - 支持 `←` / `→` 切图与 `FIT / 100%` 缩放切换。
  - **设计师专属三档画布背景切换器**（打开时默认跟随当前浅/深主题，可一键切换以检验透明 PNG 与边缘锯齿）：
    - 画廊白：`#F5F5F7`
    - 中性灰 50%：`#808080`
    - 暗房黑：`#0E0E11`

---

## 4. 全局键盘快捷键契约（Keyboard Shortcuts）

| 快捷键 | 功能说明 |
| :--- | :--- |
| `T` | **毫秒级切换 浅色（亮室浮境） / 深色（暗房浮境）** |
| `⌘K` / `Ctrl+K` 或 `/` | 聚焦顶部悬浮搜索栏并展开高级语法气泡 |
| `B` | 折叠 / 展开左侧 `184px` 常驻紧凑抽屉 |
| `I` | 切换右侧悬浮玻璃检查器 HUD 显隐 |
| `Space` | 打开 / 关闭全屏灯箱预览 |
| `←` / `→` | 灯箱模式下切换上一张 / 下一张素材 |
| `Shift / ⌘ / Ctrl + Click` | 勾选 / 取消多选素材（唤出底部批处理 HUD） |
| `Esc` | 分层退出：模态弹窗 → 全屏灯箱 → 语法气泡 → 清空多选 → 关闭检查器 |

---

## 5. Qt 6 Quick (QML) + Rust 双主题落地模板

### 5.1 响应式双主题单例 `Theme.qml`（支持手动切换 + 跟随系统主题 + 平滑变色）

```qml
// Theme.qml
pragma Singleton
import QtQuick

QtObject {
    id: theme

    // 主题模式枚举："light" | "dark" | "system"
    property string themeMode: "light" // 默认浅色：亮室浮境

    // 自动解析当前是否处于深色态（Qt 6.5+ 原生支持 Qt.styleHints.colorScheme）
    readonly property bool isDark: themeMode === "system"
        ? (Qt.styleHints.colorScheme === Qt.ColorScheme.Dark)
        : (themeMode === "dark")

    function toggleTheme() {
        themeMode = isDark ? "light" : "dark"
    }

    // 1. 中性画布与实体表面
    readonly property color bgStage:          isDark ? "#050507" : "#DEDEE4"
    readonly property color bgCanvas:         isDark ? "#0C0C0E" : "#EFEFF1"
    readonly property color bgRail:           isDark ? "#111114" : "#E6E6EA"
    readonly property color bgCard:           isDark ? "#16161A" : "#FFFFFF"
    readonly property color bgCardMedia:      isDark ? "#0E0E11" : "#E9E9EE"
    readonly property color bgHudSolid:       isDark ? "#141419" : "#F7F7FA"

    // 2. 高穿透磨砂玻璃着色层（搭配 GlassSurface.qml 的 MultiEffect 使用）
    readonly property color glassDrawer:      isDark ? "#C7121216" : "#CCF4F4F7" // 78% / 80%
    readonly property color glassHud:         isDark ? "#B818181D" : "#C7FFFFFF" // 72% / 78%
    readonly property color glassPopover:     isDark ? "#E018181E" : "#E6FFFFFF" // 88% / 90%
    readonly property color glassBadge:       isDark ? "#B80E0E12" : "#CCFFFFFF" // 72% / 80%

    // 3. 输入、交互底色与结构描边
    readonly property color bgInput:          isDark ? "#57000000" : "#0B0F0F18"
    readonly property color bgInputFocus:     isDark ? "#8F000000" : "#EBFFFFFF"
    readonly property color bgHover:          isDark ? "#0FFFFFFF" : "#0E0F0F18"
    readonly property color bgChip:           isDark ? "#0FFFFFFF" : "#0E0F0F18"

    readonly property color borderSubtle:     isDark ? "#12FFFFFF" : "#12000000" // 7%
    readonly property color borderHud:        isDark ? "#17FFFFFF" : "#14000000" // 9% / 8%
    readonly property color borderCard:       isDark ? "#12FFFFFF" : "#0F000000" // 7% / 6%
    readonly property color borderStrong:     isDark ? "#24FFFFFF" : "#1F000000" // 14% / 12%
    readonly property color highlightTop:     isDark ? "#14FFFFFF" : "#F2FFFFFF" // 顶部 1px 玻璃高光
    readonly property color shadowHudColor:   isDark ? "#85000000" : "#160F0F14" // 深色沉稳 / 浅色轻透

    // 4. 文字层级与工业焦橙强调色
    readonly property color textPrimary:      isDark ? "#F2F2F5" : "#141418"
    readonly property color textSecondary:    isDark ? "#9898A4" : "#5A5A66"
    readonly property color textMuted:        isDark ? "#62626E" : "#868694"

    readonly property color accent:           isDark ? "#FF5A1F" : "#E84B12"
    readonly property color accentHover:      isDark ? "#FF6E3A" : "#D13E0A"
    readonly property color accentSoft:       isDark ? "#29FF5A1F" : "#1AE84B12"
    readonly property color accentRing:       isDark ? "#6BFF5A1F" : "#59E84B12"
    readonly property color accentText:       isDark ? "#FF7D4D" : "#C93D0B"
    readonly property color statusOk:         isDark ? "#34D399" : "#10B981"
    readonly property color syntaxText:       isDark ? "#38BDF8" : "#0369A1"

    // 5. 字体系统
    readonly property string fontSans:        "Inter, Source Han Sans SC, PingFang SC, Microsoft YaHei"
    readonly property string fontMono:        "JetBrains Mono"

    // 6. 统一圆角与 16:9 宽屏关键尺寸（浅/深严格一致，保证零抖动）
    readonly property int radiusXs:           6
    readonly property int radiusSm:           8
    readonly property int radiusCard:         10
    readonly property int radiusSearch:       12
    readonly property int radiusInspector:    14
    readonly property int radiusDock:         16

    readonly property int railWidth:          48
    readonly property int drawerWidth:        184
    readonly property int topHudHeight:       44
    readonly property int dockHeight:         46
    readonly property int inspectorWidth:     292
    readonly property int galleryTopSafe:     68
    readonly property int galleryBottomSafe:  88

    // 7. 磨砂参数（浅色适度提高饱和度，避免发灰发脏）
    readonly property real glassBlurMax:      48
    readonly property real glassBlurStrength: 0.85
    readonly property real glassSaturation:   isDark ? 0.20 : 0.35
    readonly property int animFast:           160
    readonly property int animNormal:         220
}
```

### 5.2 双主题自适应磨砂基座 `GlassSurface.qml`（Qt 6.5+ 120fps）

```qml
// GlassSurface.qml
import QtQuick
import QtQuick.Effects

Item {
    id: root
    required property Item backdropSource   // 指向底层主画廊容器 (galleryViewport)
    property color tintColor: Theme.glassHud
    property color borderColor: Theme.borderHud
    property real cornerRadius: Theme.radiusDock
    property bool enableShadow: true

    // 1. 柔和外投影（通过 MultiEffect 或 RectangularShadow 渲染，不截断自身 clip）
    MultiEffect {
        visible: root.enableShadow
        anchors.fill: shadowBase
        source: shadowBase
        shadowEnabled: true
        shadowBlur: Theme.isDark ? 0.85 : 0.65
        shadowVerticalOffset: Theme.isDark ? 12 : 8
        shadowColor: Theme.shadowHudColor
    }

    Rectangle {
        id: shadowBase
        anchors.fill: parent
        radius: root.cornerRadius
        color: root.tintColor
        visible: false
        layer.enabled: true
    }

    // 2. 裁切后的高穿透真磨砂玻璃层
    Item {
        anchors.fill: parent
        clip: true

        ShaderEffectSource {
            id: backdropCapture
            anchors.fill: parent
            sourceItem: root.backdropSource
            live: true
            hideSource: false
            sourceRect: Qt.rect(root.x, root.y, root.width, root.height)
            visible: false
        }

        MultiEffect {
            anchors.fill: parent
            source: backdropCapture
            blurEnabled: true
            blurMax: Theme.glassBlurMax
            blur: Theme.glassBlurStrength
            saturation: Theme.glassSaturation
            maskEnabled: true
            maskSource: glassMask
        }

        Rectangle {
            id: glassMask
            anchors.fill: parent
            radius: root.cornerRadius
            visible: false
            layer.enabled: true
        }

        // 玻璃着色层 + 1px 外描边（切换主题时丝滑过渡）
        Rectangle {
            anchors.fill: parent
            radius: root.cornerRadius
            color: root.tintColor
            border.width: 1
            border.color: root.borderColor

            Behavior on color { ColorAnimation { duration: Theme.animNormal } }
            Behavior on border.color { ColorAnimation { duration: Theme.animNormal } }
        }

        // 顶部 1px 镜面内高光线（亮室浅色下提升纯净通透感，暗房深色下刻画精致边缘）
        Rectangle {
            anchors.top: parent.top
            anchors.topMargin: 1
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.leftMargin: root.cornerRadius * 0.6
            anchors.rightMargin: root.cornerRadius * 0.6
            height: 1
            color: Theme.highlightTop
            Behavior on color { ColorAnimation { duration: Theme.animNormal } }
        }
    }
}
```

### 5.3 Rust + CXX-Qt 主题持久化与系统同步要点
- **主题配置落盘**：在 Rust 侧 `AppConfig`（TOML / SQLite）持久化 `theme_mode: "light" | "dark" | "system"`，启动窗口前即通过 `CXX-Qt` 初始化 `Theme.themeMode`，避免启动白屏/黑屏闪烁。
- **原生窗口标题栏同步**：切换 `Theme.isDark` 时，通过平台 FFI 同步更新窗口原生外观——Windows 11 调用 `DwmSetWindowAttribute(DWMWA_USE_IMMERSIVE_DARK_MODE)`，macOS 切换 `NSAppearanceNameAqua` / `NSAppearanceNameDarkAqua`，确保窗口阴影与系统红绿灯质感完全统一。

---

## 6. 给 AI 改稿的快捷 Prompt 模板

你可以直接将本文档放在项目根目录，然后按场景复制以下指令给 AI：

### 场景 A：将现有 QML 界面重构为 Monolith Glass 双主题
> “请严格遵循 `@monolith_glass_design_system.md` 中的 **Monolith Glass（亮室浮境 / 暗房浮境）** 双主题规范重构当前 Qt 6 Quick 界面：
> 1. 先创建 `Theme.qml` 与 `GlassSurface.qml`，所有组件严禁硬编码颜色，必须绑定 `Theme.*`；
> 2. 保持 16:9 宽屏架构：`48px` 极窄导轨 + `184px` 常驻紧凑抽屉 + 全高穿透滚动缩略图画廊；
> 3. 顶部 `44px` 长条搜索 HUD 与底部 `46px` 常驻 Dock 均使用 `GlassSurface` 悬浮在画廊之上，支持 `T` 键在浅色默认（`#EFEFF1`）与深色暗房（`#0C0C0E`）间零抖动切换。”

### 场景 B：新增某个悬浮 HUD 或弹窗组件
> “请参照 `@monolith_glass_design_system.md` 第 1、3、5 节，为我编写一个新的 QML 悬浮面板组件。要求：使用 `GlassSurface`（`cornerRadius: Theme.radiusInspector`）、顶部 1px 内高光线、中文用 `Theme.fontSans`、数值和英文标题用 `Theme.fontMono`，并同时验证在浅色（`isDark: false`）与深色（`isDark: true`）下的对比度。”

### 场景 C：让 AI 审查当前 UI 代码是否违反规范
> “请以 `@monolith_glass_design_system.md` 第 0 节的『AI 执行铁律』和第 1 节 Token 表为标准，审查当前目录的 QML 文件，列出所有硬编码色值、在浅色模式下误用纯白画布、圆角超标或切主题可能导致布局抖动的地方，并给出修复补丁。”