// ShortcutRegistry.qml — 全局与作用域快捷键单一真相源（支持自定义持久化、作用域隔离冲突检测与实时热生效）
pragma Singleton
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

QtObject {
    id: registry

    function formatDisplay(seq: string): string {
        if (!seq || seq.length === 0) return "未绑定"
        const parts = seq.split("+")
        const pretty = []
        for (let i = 0; i < parts.length; ++i) {
            const p = parts[i]
            if (p === "Left") pretty.push("←")
            else if (p === "Right") pretty.push("→")
            else if (p === "Up") pretty.push("↑")
            else if (p === "Down") pretty.push("↓")
            else if (p === "Del" || p === "Delete") pretty.push("Delete")
            else if (p === "Esc" || p === "Escape") pretty.push("Esc")
            else if (p === "Return" || p === "Enter") pretty.push("Enter")
            else pretty.push(p)
        }
        return pretty.join(" + ")
    }

    function scopeLabel(scope: string): string {
        if (scope === "global") return "全局"
        if (scope === "gallery") return "画廊"
        if (scope === "lightbox") return "灯箱"
        if (scope === "board") return "白板"
        if (scope === "gallery|lightbox") return "画廊 / 灯箱"
        if (scope === "gallery|board") return "画廊 / 白板"
        return scope
    }

    // ---- 全局 / 导航 ----
    readonly property string seqCommandPalette:    AppShellController.resolveShortcut("seqCommandPalette", "Ctrl+P", AppShellController.shortcutRevision)
    readonly property string seqCommandPaletteAlt: AppShellController.resolveShortcut("seqCommandPaletteAlt", "J", AppShellController.shortcutRevision)
    readonly property string seqSearchFocus:       AppShellController.resolveShortcut("seqSearchFocus", "Ctrl+K", AppShellController.shortcutRevision)
    readonly property string seqSearchFocusAlt:    AppShellController.resolveShortcut("seqSearchFocusAlt", "/", AppShellController.shortcutRevision)
    readonly property string seqNavBack:           AppShellController.resolveShortcut("seqNavBack", "Alt+Left", AppShellController.shortcutRevision)
    readonly property string seqNavForward:        AppShellController.resolveShortcut("seqNavForward", "Alt+Right", AppShellController.shortcutRevision)
    readonly property string seqToggleTheme:       AppShellController.resolveShortcut("seqToggleTheme", "T", AppShellController.shortcutRevision)
    readonly property string seqToggleSidebar:     AppShellController.resolveShortcut("seqToggleSidebar", "B", AppShellController.shortcutRevision)
    readonly property string seqToggleSidebarAlt:  AppShellController.resolveShortcut("seqToggleSidebarAlt", "[", AppShellController.shortcutRevision)
    readonly property string seqToggleInspector:   AppShellController.resolveShortcut("seqToggleInspector", "I", AppShellController.shortcutRevision)
    readonly property string seqToggleFilterBar:   AppShellController.resolveShortcut("seqToggleFilterBar", "F", AppShellController.shortcutRevision)
    readonly property string seqEscape:            "Escape"

    // ---- 画廊选择 / 编辑 / 传输 ----
    readonly property string seqCopyBitmap:     AppShellController.resolveShortcut("seqCopyBitmap", "Ctrl+C", AppShellController.shortcutRevision)
    readonly property string seqPasteImport:    AppShellController.resolveShortcut("seqPasteImport", "Ctrl+V", AppShellController.shortcutRevision)
    readonly property string seqSelectAll:      AppShellController.resolveShortcut("seqSelectAll", "Ctrl+A", AppShellController.shortcutRevision)
    readonly property string seqExportSelected: AppShellController.resolveShortcut("seqExportSelected", "Ctrl+E", AppShellController.shortcutRevision)
    readonly property string seqRename:         AppShellController.resolveShortcut("seqRename", "F2", AppShellController.shortcutRevision)
    readonly property string seqDelete:         AppShellController.resolveShortcut("seqDelete", "Delete", AppShellController.shortcutRevision)
    readonly property string seqSystemTrash:    AppShellController.resolveShortcut("seqSystemTrash", "Shift+Delete", AppShellController.shortcutRevision)
    readonly property string seqOpenLightbox:   AppShellController.resolveShortcut("seqOpenLightbox", "Space", AppShellController.shortcutRevision)
    readonly property string seqRate0:          AppShellController.resolveShortcut("seqRate0", "0", AppShellController.shortcutRevision)
    readonly property string seqRate1:          AppShellController.resolveShortcut("seqRate1", "1", AppShellController.shortcutRevision)
    readonly property string seqRate2:          AppShellController.resolveShortcut("seqRate2", "2", AppShellController.shortcutRevision)
    readonly property string seqRate3:          AppShellController.resolveShortcut("seqRate3", "3", AppShellController.shortcutRevision)
    readonly property string seqRate4:          AppShellController.resolveShortcut("seqRate4", "4", AppShellController.shortcutRevision)
    readonly property string seqRate5:          AppShellController.resolveShortcut("seqRate5", "5", AppShellController.shortcutRevision)

    // ---- 灯箱预览 ----
    readonly property string seqLightboxPrev:       AppShellController.resolveShortcut("seqLightboxPrev", "Left", AppShellController.shortcutRevision)
    readonly property string seqLightboxNext:       AppShellController.resolveShortcut("seqLightboxNext", "Right", AppShellController.shortcutRevision)
    readonly property string seqLightboxMirrorX:    AppShellController.resolveShortcut("seqLightboxMirrorX", "H", AppShellController.shortcutRevision)
    readonly property string seqLightboxMirrorY:    AppShellController.resolveShortcut("seqLightboxMirrorY", "Shift+H", AppShellController.shortcutRevision)
    readonly property string seqLightboxRotateCw:   AppShellController.resolveShortcut("seqLightboxRotateCw", "R", AppShellController.shortcutRevision)
    readonly property string seqLightboxRotateCcw:  AppShellController.resolveShortcut("seqLightboxRotateCcw", "Shift+R", AppShellController.shortcutRevision)
    readonly property string seqLightboxGrid:       AppShellController.resolveShortcut("seqLightboxGrid", "G", AppShellController.shortcutRevision)
    readonly property string seqLightboxGrayscale:  AppShellController.resolveShortcut("seqLightboxGrayscale", "V", AppShellController.shortcutRevision)
    readonly property string seqLightboxEyedropper: AppShellController.resolveShortcut("seqLightboxEyedropper", "C", AppShellController.shortcutRevision)
    readonly property string seqLightboxAnnotate:   AppShellController.resolveShortcut("seqLightboxAnnotate", "A", AppShellController.shortcutRevision)
    readonly property string seqLightboxSlideshow:  AppShellController.resolveShortcut("seqLightboxSlideshow", "P", AppShellController.shortcutRevision)
    readonly property string seqLightboxLockZoom:   AppShellController.resolveShortcut("seqLightboxLockZoom", "L", AppShellController.shortcutRevision)

    // ---- 自由白板（独立 "board" 作用域，改绑全局/灯箱快捷键永不静默牵连白板） ----
    readonly property string seqBoardUndo:               AppShellController.resolveShortcut("seqBoardUndo", "Ctrl+Z", AppShellController.shortcutRevision)
    readonly property string seqBoardRedo:               AppShellController.resolveShortcut("seqBoardRedo", "Ctrl+Shift+Z", AppShellController.shortcutRevision)
    readonly property string seqBoardRedoAlt:            AppShellController.resolveShortcut("seqBoardRedoAlt", "Ctrl+Y", AppShellController.shortcutRevision)
    readonly property string seqBoardClone:              AppShellController.resolveShortcut("seqBoardClone", "Ctrl+D", AppShellController.shortcutRevision)
    readonly property string seqBoardWrapFrame:          AppShellController.resolveShortcut("seqBoardWrapFrame", "Ctrl+G", AppShellController.shortcutRevision)
    readonly property string seqBoardUngroupFrame:       AppShellController.resolveShortcut("seqBoardUngroupFrame", "Ctrl+Shift+G", AppShellController.shortcutRevision)
    readonly property string seqBoardToggleLock:         AppShellController.resolveShortcut("seqBoardToggleLock", "Ctrl+L", AppShellController.shortcutRevision)
    readonly property string seqBoardLayerUp:            AppShellController.resolveShortcut("seqBoardLayerUp", "]", AppShellController.shortcutRevision)
    readonly property string seqBoardLayerDown:          AppShellController.resolveShortcut("seqBoardLayerDown", "[", AppShellController.shortcutRevision)
    readonly property string seqBoardEditText:           AppShellController.resolveShortcut("seqBoardEditText", "Return", AppShellController.shortcutRevision)
    readonly property string seqBoardNewText:            AppShellController.resolveShortcut("seqBoardNewText", "T", AppShellController.shortcutRevision)
    readonly property string seqBoardNewFrame:           AppShellController.resolveShortcut("seqBoardNewFrame", "F", AppShellController.shortcutRevision)
    readonly property string seqBoardFlipH:              AppShellController.resolveShortcut("seqBoardFlipH", "H", AppShellController.shortcutRevision)
    readonly property string seqBoardFitAll:             AppShellController.resolveShortcut("seqBoardFitAll", "0", AppShellController.shortcutRevision)
    readonly property string seqBoardZoom100:            AppShellController.resolveShortcut("seqBoardZoom100", "1", AppShellController.shortcutRevision)
    readonly property string seqBoardAutoArrangeCompact: AppShellController.resolveShortcut("boardAutoArrangeCompact", "Alt+A", AppShellController.shortcutRevision)

    // 结构化逐项快捷键清单：每个快捷键独立一行，直接支持在线录制修改与单键恢复默认
    readonly property var shortcutDefinitions: [
        // 1. 全局与导航
        { id: "seqCommandPalette",    group: "全局与导航", scope: "global",           defaultKey: "Ctrl+P",       key: seqCommandPalette,    title: "打开全局命令面板", desc: "任意页面快跳文件夹、智能集合、标签、白板与插件动作", editable: true },
        { id: "seqCommandPaletteAlt", group: "全局与导航", scope: "gallery|board",    defaultKey: "J",            key: seqCommandPaletteAlt, title: "打开全局命令面板（单键）", desc: "画廊 / 白板下快速唤出命令面板", editable: true },
        { id: "seqSearchFocus",       group: "全局与导航", scope: "global",           defaultKey: "Ctrl+K",       key: seqSearchFocus,       title: "聚焦顶部搜索栏", desc: "唤出悬浮搜索 HUD 与高级检索气泡", editable: true },
        { id: "seqSearchFocusAlt",    group: "全局与导航", scope: "gallery|board",    defaultKey: "/",            key: seqSearchFocusAlt,    title: "聚焦顶部搜索栏（单键）", desc: "画廊 / 白板下直接开始输入检索词", editable: true },
        { id: "seqToggleFilterBar",   group: "全局与导航", scope: "gallery|lightbox", defaultKey: "F",            key: seqToggleFilterBar,   title: "切换多维筛选条 / 胶片条", desc: "画廊展开视觉筛选条，灯箱内切换底部胶片条", editable: true },
        { id: "seqNavBack",           group: "全局与导航", scope: "gallery",          defaultKey: "Alt+Left",     key: seqNavBack,           title: "浏览历史后退", desc: "同步支持鼠标后退侧键", editable: true },
        { id: "seqNavForward",        group: "全局与导航", scope: "gallery",          defaultKey: "Alt+Right",    key: seqNavForward,        title: "浏览历史前进", desc: "同步支持鼠标前进侧键", editable: true },
        { id: "seqToggleTheme",       group: "全局与导航", scope: "gallery|lightbox", defaultKey: "T",            key: seqToggleTheme,       title: "切换深色 / 浅色主题", desc: "画廊与灯箱下亮室浅色 / 暗房深色零抖动热切换", editable: true },
        { id: "seqToggleSidebar",     group: "全局与导航", scope: "global",           defaultKey: "B",            key: seqToggleSidebar,     title: "折叠左侧抽屉 / 切换灯箱背景", desc: "画廊与白板折叠侧栏，灯箱内切换画布背景", editable: true },
        { id: "seqToggleSidebarAlt",  group: "全局与导航", scope: "gallery",          defaultKey: "[",            key: seqToggleSidebarAlt,  title: "折叠左侧抽屉（画廊备选）", desc: "画廊视图下快速收起或展开侧栏", editable: true },
        { id: "seqToggleInspector",   group: "全局与导航", scope: "global",           defaultKey: "I",            key: seqToggleInspector,   title: "展开 / 收起属性检查器", desc: "显示或隐藏右侧素材元信息面板", editable: true },
        { id: "seqEscape",            group: "全局与导航", scope: "global",           defaultKey: "Escape",       key: seqEscape,            title: "关闭弹窗 / 退出灯箱 / 清空选择", desc: "系统保留键，不可修改", editable: false },

        // 2. 画廊与素材管理
        { id: "seqOpenLightbox",      group: "画廊与素材管理", scope: "gallery",          defaultKey: "Space",        key: seqOpenLightbox,      title: "打开 / 关闭全屏灯箱", desc: "0ms 打开选中素材全屏预览（也支持双击）", editable: true },
        { id: "seqSelectAll",         group: "画廊与素材管理", scope: "gallery|board",    defaultKey: "Ctrl+A",       key: seqSelectAll,         title: "全选当前视图项", desc: "选中当前画廊素材或白板全部节点", editable: true },
        { id: "seqCopyBitmap",        group: "画廊与素材管理", scope: "global",           defaultKey: "Ctrl+C",       key: seqCopyBitmap,        title: "复制素材位图 / 白板节点", desc: "复制选中素材位图或白板节点到剪贴板", editable: true },
        { id: "seqPasteImport",       group: "画廊与素材管理", scope: "gallery|board",    defaultKey: "Ctrl+V",       key: seqPasteImport,       title: "粘贴剪贴板图片 / 节点", desc: "画廊直接粘贴入库，白板粘贴节点", editable: true },
        { id: "seqExportSelected",    group: "画廊与素材管理", scope: "gallery",          defaultKey: "Ctrl+E",       key: seqExportSelected,    title: "批量导出选中原图", desc: "打开批量转码与模板重命名导出面板", editable: true },
        { id: "seqRename",            group: "画廊与素材管理", scope: "gallery|board",    defaultKey: "F2",           key: seqRename,            title: "重命名文件夹 / 素材 / 小画板", desc: "单选文件夹或小画板内联重命名，多选素材批量重命名", editable: true },
        { id: "seqDelete",            group: "画廊与素材管理", scope: "gallery|board",    defaultKey: "Delete",       key: seqDelete,            title: "移入回收站 / 删除白板节点", desc: "索引库仅移除索引，托管库移入回收站，白板移出选中节点", editable: true },
        { id: "seqSystemTrash",       group: "画廊与素材管理", scope: "gallery",          defaultKey: "Shift+Delete", key: seqSystemTrash,       title: "直接移入系统回收站", desc: "将选中素材的本地文件移入操作系统回收站", editable: true },
        { id: "seqRate0",             group: "画廊与素材管理", scope: "gallery|lightbox", defaultKey: "0",            key: seqRate0,             title: "清除评星 / 灯箱自适应缩放", desc: "画廊清除星级，灯箱内重置为自适应视口", editable: true },
        { id: "seqRate1",             group: "画廊与素材管理", scope: "gallery|lightbox", defaultKey: "1",            key: seqRate1,             title: "评为 1 星 / 灯箱 100% 原图", desc: "画廊设为 1 星，灯箱内切换原始像素尺寸", editable: true },
        { id: "seqRate2",             group: "画廊与素材管理", scope: "gallery",          defaultKey: "2",            key: seqRate2,             title: "评为 2 星", desc: "为选中素材标记 2 星（再次按下清零）", editable: true },
        { id: "seqRate3",             group: "画廊与素材管理", scope: "gallery",          defaultKey: "3",            key: seqRate3,             title: "评为 3 星", desc: "为选中素材标记 3 星（再次按下清零）", editable: true },
        { id: "seqRate4",             group: "画廊与素材管理", scope: "gallery",          defaultKey: "4",            key: seqRate4,             title: "评为 4 星", desc: "为选中素材标记 4 星（再次按下清零）", editable: true },
        { id: "seqRate5",             group: "画廊与素材管理", scope: "gallery",          defaultKey: "5",            key: seqRate5,             title: "评为 5 星", desc: "为选中素材标记 5 星（再次按下清零）", editable: true },

        // 3. 全屏灯箱预览
        { id: "seqLightboxPrev",       group: "全屏灯箱预览", scope: "lightbox", defaultKey: "Left",         key: seqLightboxPrev,       title: "上一张素材", desc: "在全屏灯箱中切换至上一张图片", editable: true },
        { id: "seqLightboxNext",       group: "全屏灯箱预览", scope: "lightbox", defaultKey: "Right",        key: seqLightboxNext,       title: "下一张素材", desc: "在全屏灯箱中切换至下一张图片", editable: true },
        { id: "seqLightboxRotateCw",   group: "全屏灯箱预览", scope: "lightbox", defaultKey: "R",            key: seqLightboxRotateCw,   title: "顺时针旋转 90°", desc: "非破坏性预览旋转", editable: true },
        { id: "seqLightboxRotateCcw",  group: "全屏灯箱预览", scope: "lightbox", defaultKey: "Shift+R",      key: seqLightboxRotateCcw,  title: "逆时针旋转 90°", desc: "非破坏性预览旋转", editable: true },
        { id: "seqLightboxMirrorX",    group: "全屏灯箱预览", scope: "lightbox", defaultKey: "H",            key: seqLightboxMirrorX,    title: "水平镜像翻转", desc: "审图时快速检查构图与透视平衡", editable: true },
        { id: "seqLightboxMirrorY",    group: "全屏灯箱预览", scope: "lightbox", defaultKey: "Shift+H",      key: seqLightboxMirrorY,    title: "垂直镜像翻转", desc: "上下镜像预览当前图像", editable: true },
        { id: "seqLightboxGrid",       group: "全屏灯箱预览", scope: "lightbox", defaultKey: "G",            key: seqLightboxGrid,       title: "切换构图参考线", desc: "循环切换三分法、对角线与中心参考线", editable: true },
        { id: "seqLightboxGrayscale",  group: "全屏灯箱预览", scope: "lightbox", defaultKey: "V",            key: seqLightboxGrayscale,  title: "灰阶明度检视", desc: "切换黑白明度视图检查素描关系", editable: true },
        { id: "seqLightboxEyedropper", group: "全屏灯箱预览", scope: "lightbox", defaultKey: "C",            key: seqLightboxEyedropper, title: "开启 / 关闭像素吸管", desc: "实时取样像素 HEX / RGB 颜色", editable: true },
        { id: "seqLightboxAnnotate",   group: "全屏灯箱预览", scope: "lightbox", defaultKey: "A",            key: seqLightboxAnnotate,   title: "开启 / 关闭图钉批注", desc: "在画面任意坐标添加评审批注", editable: true },
        { id: "seqLightboxSlideshow",  group: "全屏灯箱预览", scope: "lightbox", defaultKey: "P",            key: seqLightboxSlideshow,  title: "开始 / 暂停幻灯片巡检", desc: "按设定间隔自动浏览当前列表", editable: true },
        { id: "seqLightboxLockZoom",   group: "全屏灯箱预览", scope: "lightbox", defaultKey: "L",            key: seqLightboxLockZoom,   title: "锁定 / 解锁缩放倍率", desc: "切换前后图片时保持当前缩放与视口位置", editable: true },

        // 4. 自由白板（独立白板作用域）
        { id: "seqBoardUndo",            group: "自由白板", scope: "board", defaultKey: "Ctrl+Z",       key: seqBoardUndo,               title: "撤销白板操作", desc: "撤销上一步节点移动、缩放或排版", editable: true },
        { id: "seqBoardRedo",            group: "自由白板", scope: "board", defaultKey: "Ctrl+Shift+Z", key: seqBoardRedo,               title: "重做白板操作", desc: "恢复已撤销的白板编辑步骤", editable: true },
        { id: "seqBoardRedoAlt",         group: "自由白板", scope: "board", defaultKey: "Ctrl+Y",       key: seqBoardRedoAlt,            title: "重做白板操作（备选）", desc: "Windows 习惯重做快捷键", editable: true },
        { id: "seqBoardClone",           group: "自由白板", scope: "board", defaultKey: "Ctrl+D",       key: seqBoardClone,              title: "复制副本", desc: "在白板内克隆当前选中节点", editable: true },
        { id: "seqBoardWrapFrame",       group: "自由白板", scope: "board", defaultKey: "Ctrl+G",       key: seqBoardWrapFrame,          title: "编组为画框", desc: "用小画板（Frame）包裹当前选中节点", editable: true },
        { id: "seqBoardUngroupFrame",    group: "自由白板", scope: "board", defaultKey: "Ctrl+Shift+G", key: seqBoardUngroupFrame,       title: "解散画框", desc: "解散选中的小画板并保留其内部节点", editable: true },
        { id: "seqBoardToggleLock",      group: "自由白板", scope: "board", defaultKey: "Ctrl+L",       key: seqBoardToggleLock,         title: "锁定 / 解锁节点", desc: "锁定或解锁选中节点（含画框子节点）", editable: true },
        { id: "seqBoardLayerUp",         group: "自由白板", scope: "board", defaultKey: "]",            key: seqBoardLayerUp,            title: "上移图层", desc: "将选中白板节点上移一层", editable: true },
        { id: "seqBoardLayerDown",       group: "自由白板", scope: "board", defaultKey: "[",            key: seqBoardLayerDown,          title: "下移图层", desc: "将选中白板节点下移一层", editable: true },
        { id: "seqBoardEditText",        group: "自由白板", scope: "board", defaultKey: "Return",       key: seqBoardEditText,           title: "编辑文本注释", desc: "对选中的文字便签节点立即进入编辑态", editable: true },
        { id: "seqBoardNewText",         group: "自由白板", scope: "board", defaultKey: "T",            key: seqBoardNewText,            title: "新建文本", desc: "在当前白板视口中心创建文字便签节点", editable: true },
        { id: "seqBoardNewFrame",        group: "自由白板", scope: "board", defaultKey: "F",            key: seqBoardNewFrame,           title: "新建画框", desc: "在当前白板视口中心创建小画板（Frame）", editable: true },
        { id: "seqBoardFlipH",           group: "自由白板", scope: "board", defaultKey: "H",            key: seqBoardFlipH,              title: "水平翻转", desc: "非破坏性水平镜像当前选中的白板图片", editable: true },
        { id: "seqBoardFitAll",          group: "自由白板", scope: "board", defaultKey: "0",            key: seqBoardFitAll,             title: "适应画布", desc: "缩放并居中展示白板全部内容", editable: true },
        { id: "seqBoardZoom100",         group: "自由白板", scope: "board", defaultKey: "1",            key: seqBoardZoom100,            title: "1:1 缩放", desc: "将白板画布缩放重置为 100%", editable: true },
        { id: "boardAutoArrangeCompact", group: "自由白板", scope: "board", defaultKey: "Alt+A",        key: seqBoardAutoArrangeCompact, title: "紧凑排列", desc: "对多选节点（≥2 项）执行 PureRef 紧凑拼贴排版", editable: true },

        // 5. 鼠标与固定交互
        { id: "fixedZoomWheel",        group: "鼠标与固定交互", scope: "gallery", defaultKey: "Ctrl + 滚轮",  key: "Ctrl + 滚轮",  title: "实时缩放画廊列数", desc: "2~12 列无缝重排缩略图密度", editable: false },
        { id: "fixedBoardPan",         group: "鼠标与固定交互", scope: "board",   defaultKey: "Space + 拖拽", key: "Space + 拖拽", title: "平移自由白板画布", desc: "按住空格键并拖动鼠标自由漫游白板；单击空格预览选中图片", editable: false }
    ]

    readonly property int customizedCount: {
        let n = 0
        for (let i = 0; i < registry.shortcutDefinitions.length; ++i) {
            const item = registry.shortcutDefinitions[i]
            if (item.editable && String(item.key) !== String(item.defaultKey)) n += 1
        }
        return n
    }

    function scopeTokens(s: string): var {
        if (s === "global") return ["gallery", "lightbox", "board"]
        return s.split("|")
    }

    function scopesOverlap(a: string, b: string): bool {
        const ta = scopeTokens(a)
        const tb = scopeTokens(b)
        for (let i = 0; i < ta.length; ++i) {
            if (tb.indexOf(ta[i]) >= 0) return true
        }
        return false
    }

    function findDefinition(actionId: string): var {
        for (let i = 0; i < registry.shortcutDefinitions.length; ++i) {
            if (registry.shortcutDefinitions[i].id === actionId) return registry.shortcutDefinitions[i]
        }
        return null
    }

    function findConflict(actionId: string, candidateSeq: string): var {
        const target = findDefinition(actionId)
        if (!target || !candidateSeq || candidateSeq.length === 0) return null
        const norm = candidateSeq.toLowerCase()
        for (let i = 0; i < registry.shortcutDefinitions.length; ++i) {
            const item = registry.shortcutDefinitions[i]
            if (item.id === actionId) continue
            if (!scopesOverlap(String(target.scope), String(item.scope))) continue
            if (String(item.key || "").toLowerCase() === norm) return item
        }
        return null
    }

    function applyShortcut(actionId: string, newSeq: string): var {
        const target = findDefinition(actionId)
        if (!target || !target.editable) return { ok: false, reason: "此快捷键不可修改" }
        if (!newSeq || newSeq.length === 0) return { ok: false, reason: "无效快捷键" }
        if (newSeq.toLowerCase() === "escape") return { ok: false, reason: "Esc 为系统保留键，无法绑定" }

        const conflict = findConflict(actionId, newSeq)
        if (conflict) {
            return { ok: false, reason: "快捷键 " + formatDisplay(newSeq) + " 已被「" + String(conflict.title) + "」占用" }
        }

        if (newSeq === String(target.defaultKey)) {
            AppShellController.resetShortcutOverride(actionId)
        } else {
            AppShellController.setShortcutOverride(actionId, newSeq)
        }
        return { ok: true, reason: "" }
    }

    function resetShortcut(actionId: string): void {
        AppShellController.resetShortcutOverride(actionId)
    }
}
