# MiaoPic 灵感捕获助手（Chrome / Edge MV3 扩展）

极简零构建依赖的浏览器伴侣扩展，支持在网页图片上悬停点击 **「存入 MiaoPic」** 或右键菜单 **「存入 MiaoPic 素材库」**，将图片连同来源链接与 AI Prompt / 模型参数一键同步到本机 MiaoPic 素材库。

## 安装步骤（加载已解压扩展）

1. 打开 Chrome（`chrome://extensions`）或 Edge（`edge://extensions`），开启右上角 **开发者模式**。
2. 点击 **加载已解压的扩展程序**，选择本目录：`v3/extensions/browser-capture`。
3. 打开 MiaoPic 桌面端 → **偏好设置 → MCP 与外部工具**，启动本地服务，并复制 **浏览器采集令牌（Ingest Token）**。
4. 点击浏览器工具栏的 MiaoPic 扩展图标，粘贴采集地址与采集令牌并点击 **保存配对**。

## 站点适配器架构

- `adapters/midjourney.js`：解析 Midjourney Prompt、`--v`/`--niji` 模型版本与 `--seed`。
- `adapters/jimeng.js`：解析即梦 / Dreamina 页面 Prompt 与模型信息。
- `adapters/keling.js`：解析可灵 / KlingAI 页面 Prompt。
- `adapters/generic.js`：通用降级适配器，提取图片 `alt`、页面标题与来源 URL。
- `adapters/registry.js`：按域名优先匹配专用适配器，站点 DOM 变更时可独立更新对应适配器文件，无需重新编译桌面端。
