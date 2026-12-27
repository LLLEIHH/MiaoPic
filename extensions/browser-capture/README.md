# MiaoPic 灵感捕获助手（Chrome / Edge / Firefox 跨浏览器扩展 v1.0.0）

零构建依赖的跨浏览器图片采集插件，与本机 MiaoPic 桌面端（`127.0.0.1:47821` + `Ingest Token` 安全鉴权）实时同步文件夹树，支持五种采集方式及 AI 绘图 Prompt 元数据自动提取。

## 五大核心功能

1. **拖动图片采集**
   - 拖动网页图片超过 `24px`，右侧自动滑出 Shadow DOM 文件夹树面板并展示图片预览。
   - 直接拖到任意文件夹或「未分类」上松手 → 立即存入。
   - 在其他位置松手 → 面板保持打开并进入**交互态**，可自由打字搜索/新建、右键创建同级或子文件夹、点击目标目录保存。
   - 支持三态开关：**开启 / 对当前网站关闭 / 全局关闭**（面板底部与扩展弹窗实时同步）。
2. **区域截图采集（高品质无损）** — 快捷键 `Alt+Shift+A`
   - 基于 `captureVisibleTab` 冻结网页无损 PNG 帧（不含浏览器书签栏与地址栏），按真实物理像素比例精确裁剪。
   - 支持 8 方向边角微调与选区整体拖拽，工具条提供 **直接存入**、**选文件夹存入**、**取消**。
3. **浏览器可视范围采集** — 快捷键 `Alt+Shift+V`
   - 仅截取网页可视内容区（绝不暴露浏览器书签栏、标签页或系统桌面），物理像素无损 PNG 零弹窗自动存入素材库。
4. **保存画板图片** — 快捷键 `Alt+Shift+B`
   - 自动扫描当前页面所有大图（支持 `<img>`、`srcset` 最高分辨率、懒加载属性、CSS 背景大图及常见图床高清原图升级，自动过滤 `<150px` 小图标）。
   - 以清理后的页面标题（降级取域名）作为根级文件夹名（同名目录自动复用，配合 BLAKE3 去重适合画板增量补采），后台并发入库并显示进度条与停止按钮。
5. **批量保存网页图片** — 快捷键 `Alt+Shift+M`
   - 全屏 Shadow DOM 浮层弹窗：左侧图片网格（复选框、物理分辨率与格式角标、全选/反选/取消全选/重新扫描）；右侧筛选尺寸、筛选格式、添加文件夹（弹出共享文件夹树）、添加标签；右下角取消与保存。

## 采集文件夹树交互

- **顶部搜索框**：实时模糊过滤并自动展开匹配路径；若不存在完全同名文件夹，置顶显示 **`+ 新建文件夹「关键词」`**（点击或按 `Enter` 在根目录创建并自动选中高亮）。
- **文件夹右键菜单**：在任意文件夹上右键，可 **新建同级文件夹** 或 **新建子文件夹**。

## 打包构建（Chromium 与 Firefox）

需要本机 Node.js（零第三方依赖）：

```bash
node v3/extensions/browser-capture/scripts/build.mjs
```

构建产物位于 `v3/extensions/browser-capture/dist/`：
- `dist/chromium/` 与 `dist/miaopic-browser-capture-chromium.zip`（适用于 Chrome / Edge）
- `dist/firefox/` 与 `dist/miaopic-browser-capture-firefox.zip`（适用于 Firefox MV3 `109+`）

## 安装与自动连接

1. **Chrome / Edge**：打开 `chrome://extensions` 或 `edge://extensions` → 开启 **开发者模式** → **加载已解压的扩展程序** → 选择 `v3/extensions/browser-capture`（或 `dist/chromium`）。
2. **Firefox**：打开 `about:debugging#/runtime/this-firefox` → **临时载入附加组件** → 选择 `dist/firefox/manifest.json`（或导入 `miaopic-browser-capture-firefox.zip`）。
3. **首次自动连接**：打开 MiaoPic 桌面端（本地采集服务默认随软件自启），点击浏览器工具栏的 MiaoPic 图标或直接拖动/采集网页图片，扩展会自动发现本机端口并在桌面端弹出确认框，点击 **「允许连接」** 即可自动保存密钥并完成配对（此后永久免配对）。如需手动配对，仍可在桌面端 **偏好设置 → AI 与 MCP → 浏览器采集插件** 复制配对码粘贴。

## 站点适配器

- `adapters/midjourney.js`：解析 Midjourney Prompt、`--v`/`--niji` 与 `--seed`。
- `adapters/jimeng.js`：解析即梦 / Dreamina 页面 Prompt 与模型信息。
- `adapters/keling.js`：解析可灵 / KlingAI 页面 Prompt。
- `adapters/generic.js`：通用降级适配器，提取图片 `alt`、页面标题与来源 URL。
- `adapters/registry.js`：按域名优先匹配专用适配器。
