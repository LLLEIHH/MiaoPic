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
        if (scope === "lightbox-video") return "灯箱视频"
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
    readonly property string seqToggleMaximize:    AppShellController.resolveShortcut("seqToggleMaximize", "F11", AppShellController.shortcutRevision)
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

    // ---- 灯箱视频播控（独立 "lightbox-video" 作用域，仅视频播放时生效） ----
    readonly property string seqVideoTogglePlay:    AppShellController.resolveShortcut("seqVideoTogglePlay", "K", AppShellController.shortcutRevision)
    readonly property string seqVideoStepPrev:      AppShellController.resolveShortcut("seqVideoStepPrev", ",", AppShellController.shortcutRevision)
    readonly property string seqVideoStepNext:      AppShellController.resolveShortcut("seqVideoStepNext", ".", AppShellController.shortcutRevision)
    readonly property string seqVideoSeekBack:      AppShellController.resolveShortcut("seqVideoSeekBack", "Shift+Left", AppShellController.shortcutRevision)
    readonly property string seqVideoSeekForward:   AppShellController.resolveShortcut("seqVideoSeekForward", "Shift+Right", AppShellController.shortcutRevision)
    readonly property string seqVideoSpeedDown:     AppShellController.resolveShortcut("seqVideoSpeedDown", "[", AppShellController.shortcutRevision)
    readonly property string seqVideoSpeedUp:       AppShellController.resolveShortcut("seqVideoSpeedUp", "]", AppShellController.shortcutRevision)
    readonly property string seqVideoToggleMute:    AppShellController.resolveShortcut("seqVideoToggleMute", "M", AppShellController.shortcutRevision)
    readonly property string seqVideoCaptureFrame:  AppShellController.resolveShortcut("seqVideoCaptureFrame", "Ctrl+Shift+S", AppShellController.shortcutRevision)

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
        { id: "seqCommandPalette",    group: "全局与导航", scope: "global",           defaultKey: "Ctrl+P",       key: seqCommandPalette,    title: "打开命令面板", desc: "快速跳转文件夹、标签、白板或执行命令", editable: true },
        { id: "seqCommandPaletteAlt", group: "全局与导航", scope: "gallery|board",    defaultKey: "J",            key: seqCommandPaletteAlt, title: "打开命令面板（单键）", desc: "", editable: true },
        { id: "seqSearchFocus",       group: "全局与导航", scope: "global",           defaultKey: "Ctrl+K",       key: seqSearchFocus,       title: "聚焦搜索栏", desc: "", editable: true },
        { id: "seqSearchFocusAlt",    group: "全局与导航", scope: "gallery|board",    defaultKey: "/",            key: seqSearchFocusAlt,    title: "聚焦搜索栏（单键）", desc: "", editable: true },
        { id: "seqToggleFilterBar",   group: "全局与导航", scope: "gallery|lightbox", defaultKey: "F",            key: seqToggleFilterBar,   title: "切换筛选条 / 底片条", desc: "画廊开关筛选条，灯箱开关底片条", editable: true },
        { id: "seqNavBack",           group: "全局与导航", scope: "gallery",          defaultKey: "Alt+Left",     key: seqNavBack,           title: "后退", desc: "也支持鼠标侧键", editable: true },
        { id: "seqNavForward",        group: "全局与导航", scope: "gallery",          defaultKey: "Alt+Right",    key: seqNavForward,        title: "前进", desc: "也支持鼠标侧键", editable: true },
        { id: "seqToggleTheme",       group: "全局与导航", scope: "gallery|lightbox", defaultKey: "T",            key: seqToggleTheme,       title: "切换深色 / 浅色主题", desc: "", editable: true },
        { id: "seqToggleSidebar",     group: "全局与导航", scope: "global",           defaultKey: "B",            key: seqToggleSidebar,     title: "收起侧边栏 / 切换灯箱背景", desc: "画廊与白板开关侧栏，灯箱切换背景", editable: true },
        { id: "seqToggleSidebarAlt",  group: "全局与导航", scope: "gallery",          defaultKey: "[",            key: seqToggleSidebarAlt,  title: "收起侧边栏（备选）", desc: "", editable: true },
        { id: "seqToggleInspector",   group: "全局与导航", scope: "global",           defaultKey: "I",            key: seqToggleInspector,   title: "开关属性检查器", desc: "", editable: true },
        { id: "seqToggleMaximize",    group: "全局与导航", scope: "global",           defaultKey: "F11",          key: seqToggleMaximize,    title: "最大化 / 还原窗口", desc: "画廊、大图预览、视频播放及独立窗口均支持", editable: true },
        { id: "seqEscape",            group: "全局与导航", scope: "global",           defaultKey: "Escape",       key: seqEscape,            title: "关闭弹窗 / 退出灯箱 / 取消选择", desc: "系统保留，不可修改", editable: false },

        // 2. 画廊与素材管理
        { id: "seqOpenLightbox",      group: "画廊与素材管理", scope: "gallery|lightbox", defaultKey: "Space",        key: seqOpenLightbox,      title: "打开 / 关闭大图预览", desc: "也支持双击卡片", editable: true },
        { id: "seqSelectAll",         group: "画廊与素材管理", scope: "gallery|board",    defaultKey: "Ctrl+A",       key: seqSelectAll,         title: "全选", desc: "", editable: true },
        { id: "seqCopyBitmap",        group: "画廊与素材管理", scope: "global",           defaultKey: "Ctrl+C",       key: seqCopyBitmap,        title: "复制图片 / 白板项", desc: "", editable: true },
        { id: "seqPasteImport",       group: "画廊与素材管理", scope: "gallery|board",    defaultKey: "Ctrl+V",       key: seqPasteImport,       title: "粘贴图片 / 白板项", desc: "画廊粘贴导入，白板粘贴元素", editable: true },
        { id: "seqExportSelected",    group: "画廊与素材管理", scope: "gallery",          defaultKey: "Ctrl+E",       key: seqExportSelected,    title: "批量导出选中素材", desc: "", editable: true },
        { id: "seqRename",            group: "画廊与素材管理", scope: "gallery|board",    defaultKey: "F2",           key: seqRename,            title: "重命名", desc: "支持文件夹、素材与小画板", editable: true },
        { id: "seqDelete",            group: "画廊与素材管理", scope: "gallery|board",    defaultKey: "Delete",       key: seqDelete,            title: "删除 / 移入回收站 / 移出白板", desc: "选中文件夹弹出保留或删除素材选项；素材索引库仅移出索引，托管库移入回收站", editable: true },
        { id: "seqSystemTrash",       group: "画廊与素材管理", scope: "gallery",          defaultKey: "Shift+Delete", key: seqSystemTrash,       title: "移入系统回收站", desc: "将原文件移入系统回收站", editable: true },
        { id: "seqRate0",             group: "画廊与素材管理", scope: "gallery|lightbox", defaultKey: "0",            key: seqRate0,             title: "清除评分 / 灯箱适应窗口", desc: "", editable: true },
        { id: "seqRate1",             group: "画廊与素材管理", scope: "gallery|lightbox", defaultKey: "1",            key: seqRate1,             title: "评为 1 星 / 灯箱 100%", desc: "", editable: true },
        { id: "seqRate2",             group: "画廊与素材管理", scope: "gallery|lightbox", defaultKey: "2",            key: seqRate2,             title: "评为 2 星", desc: "再按一次清除评分", editable: true },
        { id: "seqRate3",             group: "画廊与素材管理", scope: "gallery|lightbox", defaultKey: "3",            key: seqRate3,             title: "评为 3 星", desc: "再按一次清除评分", editable: true },
        { id: "seqRate4",             group: "画廊与素材管理", scope: "gallery|lightbox", defaultKey: "4",            key: seqRate4,             title: "评为 4 星", desc: "再按一次清除评分", editable: true },
        { id: "seqRate5",             group: "画廊与素材管理", scope: "gallery|lightbox", defaultKey: "5",            key: seqRate5,             title: "评为 5 星", desc: "再按一次清除评分", editable: true },

        // 3. 全屏灯箱预览
        { id: "seqLightboxPrev",       group: "全屏灯箱预览", scope: "lightbox", defaultKey: "Left",         key: seqLightboxPrev,       title: "上一张", desc: "", editable: true },
        { id: "seqLightboxNext",       group: "全屏灯箱预览", scope: "lightbox", defaultKey: "Right",        key: seqLightboxNext,       title: "下一张", desc: "", editable: true },
        { id: "seqLightboxRotateCw",   group: "全屏灯箱预览", scope: "lightbox", defaultKey: "R",            key: seqLightboxRotateCw,   title: "顺时针旋转 90°", desc: "仅旋转预览，不改原图", editable: true },
        { id: "seqLightboxRotateCcw",  group: "全屏灯箱预览", scope: "lightbox", defaultKey: "Shift+R",      key: seqLightboxRotateCcw,  title: "逆时针旋转 90°", desc: "仅旋转预览，不改原图", editable: true },
        { id: "seqLightboxMirrorX",    group: "全屏灯箱预览", scope: "lightbox", defaultKey: "H",            key: seqLightboxMirrorX,    title: "水平翻转", desc: "", editable: true },
        { id: "seqLightboxMirrorY",    group: "全屏灯箱预览", scope: "lightbox", defaultKey: "Shift+H",      key: seqLightboxMirrorY,    title: "垂直翻转", desc: "", editable: true },
        { id: "seqLightboxGrid",       group: "全屏灯箱预览", scope: "lightbox", defaultKey: "G",            key: seqLightboxGrid,       title: "切换构图辅助线", desc: "", editable: true },
        { id: "seqLightboxGrayscale",  group: "全屏灯箱预览", scope: "lightbox", defaultKey: "V",            key: seqLightboxGrayscale,  title: "灰阶预览", desc: "切换黑白视图查看明暗关系", editable: true },
        { id: "seqLightboxEyedropper", group: "全屏灯箱预览", scope: "lightbox", defaultKey: "C",            key: seqLightboxEyedropper, title: "开关吸管取色", desc: "", editable: true },
        { id: "seqLightboxAnnotate",   group: "全屏灯箱预览", scope: "lightbox", defaultKey: "A",            key: seqLightboxAnnotate,   title: "开关图钉批注", desc: "", editable: true },
        { id: "seqLightboxSlideshow",  group: "全屏灯箱预览", scope: "lightbox", defaultKey: "P",            key: seqLightboxSlideshow,  title: "播放 / 暂停幻灯片", desc: "", editable: true },
        { id: "seqLightboxLockZoom",   group: "全屏灯箱预览", scope: "lightbox", defaultKey: "L",            key: seqLightboxLockZoom,   title: "锁定缩放比例", desc: "切图时保持当前缩放与位置", editable: true },

        // 3b. 灯箱视频播控
        { id: "seqVideoTogglePlay",    group: "灯箱视频播控", scope: "lightbox-video", defaultKey: "K",            key: seqVideoTogglePlay,    title: "播放 / 暂停视频", desc: "视频灯箱下 Space 同样支持播放 / 暂停，Esc 关闭灯箱", editable: true },
        { id: "seqVideoStepPrev",      group: "灯箱视频播控", scope: "lightbox-video", defaultKey: ",",            key: seqVideoStepPrev,      title: "上一帧 (-1 帧)", desc: "自动暂停并精准回退一帧", editable: true },
        { id: "seqVideoStepNext",      group: "灯箱视频播控", scope: "lightbox-video", defaultKey: ".",            key: seqVideoStepNext,      title: "下一帧 (+1 帧)", desc: "自动暂停并精准前进一帧", editable: true },
        { id: "seqVideoSeekBack",      group: "灯箱视频播控", scope: "lightbox-video", defaultKey: "Shift+Left",   key: seqVideoSeekBack,      title: "快退 5 秒", desc: "", editable: true },
        { id: "seqVideoSeekForward",   group: "灯箱视频播控", scope: "lightbox-video", defaultKey: "Shift+Right",  key: seqVideoSeekForward,   title: "快进 5 秒", desc: "", editable: true },
        { id: "seqVideoSpeedDown",     group: "灯箱视频播控", scope: "lightbox-video", defaultKey: "[",            key: seqVideoSpeedDown,     title: "降低倍速", desc: "在 0.25× ~ 3.0× 之间步进切换", editable: true },
        { id: "seqVideoSpeedUp",       group: "灯箱视频播控", scope: "lightbox-video", defaultKey: "]",            key: seqVideoSpeedUp,       title: "提高倍速", desc: "在 0.25× ~ 3.0× 之间步进切换", editable: true },
        { id: "seqVideoToggleMute",    group: "灯箱视频播控", scope: "lightbox-video", defaultKey: "M",            key: seqVideoToggleMute,    title: "静音 / 取消静音", desc: "", editable: true },
        { id: "seqVideoCaptureFrame",  group: "灯箱视频播控", scope: "lightbox-video", defaultKey: "Ctrl+Shift+S", key: seqVideoCaptureFrame,  title: "截取当前帧并入库", desc: "自动保存 PNG 至当前文件夹并记录视频血缘", editable: true },

        // 4. 自由白板（独立白板作用域）
        { id: "seqBoardUndo",            group: "自由白板", scope: "board", defaultKey: "Ctrl+Z",       key: seqBoardUndo,               title: "撤销", desc: "", editable: true },
        { id: "seqBoardRedo",            group: "自由白板", scope: "board", defaultKey: "Ctrl+Shift+Z", key: seqBoardRedo,               title: "重做", desc: "", editable: true },
        { id: "seqBoardRedoAlt",         group: "自由白板", scope: "board", defaultKey: "Ctrl+Y",       key: seqBoardRedoAlt,            title: "重做（备选）", desc: "", editable: true },
        { id: "seqBoardClone",           group: "自由白板", scope: "board", defaultKey: "Ctrl+D",       key: seqBoardClone,              title: "复制副本", desc: "", editable: true },
        { id: "seqBoardWrapFrame",       group: "自由白板", scope: "board", defaultKey: "Ctrl+G",       key: seqBoardWrapFrame,          title: "编组为小画板", desc: "", editable: true },
        { id: "seqBoardUngroupFrame",    group: "自由白板", scope: "board", defaultKey: "Ctrl+Shift+G", key: seqBoardUngroupFrame,       title: "解散小画板", desc: "保留内部内容", editable: true },
        { id: "seqBoardToggleLock",      group: "自由白板", scope: "board", defaultKey: "Ctrl+L",       key: seqBoardToggleLock,         title: "锁定 / 解锁", desc: "", editable: true },
        { id: "seqBoardLayerUp",         group: "自由白板", scope: "board", defaultKey: "]",            key: seqBoardLayerUp,            title: "上移一层", desc: "", editable: true },
        { id: "seqBoardLayerDown",       group: "自由白板", scope: "board", defaultKey: "[",            key: seqBoardLayerDown,          title: "下移一层", desc: "", editable: true },
        { id: "seqBoardEditText",        group: "自由白板", scope: "board", defaultKey: "Return",       key: seqBoardEditText,           title: "编辑文字", desc: "", editable: true },
        { id: "seqBoardNewText",         group: "自由白板", scope: "board", defaultKey: "T",            key: seqBoardNewText,            title: "新建文字", desc: "", editable: true },
        { id: "seqBoardNewFrame",        group: "自由白板", scope: "board", defaultKey: "F",            key: seqBoardNewFrame,           title: "新建小画板", desc: "", editable: true },
        { id: "seqBoardFlipH",           group: "自由白板", scope: "board", defaultKey: "H",            key: seqBoardFlipH,              title: "水平翻转", desc: "仅翻转显示，不改原图", editable: true },
        { id: "seqBoardFitAll",          group: "自由白板", scope: "board", defaultKey: "0",            key: seqBoardFitAll,             title: "适应画布", desc: "居中显示全部内容", editable: true },
        { id: "seqBoardZoom100",         group: "自由白板", scope: "board", defaultKey: "1",            key: seqBoardZoom100,            title: "缩放至 100%", desc: "", editable: true },
        { id: "boardAutoArrangeCompact", group: "自由白板", scope: "board", defaultKey: "Alt+A",        key: seqBoardAutoArrangeCompact, title: "紧凑排列", desc: "将多个选中项紧凑拼贴", editable: true },

        // 5. 鼠标与固定交互
        { id: "fixedZoomWheel",        group: "鼠标与固定交互", scope: "gallery", defaultKey: "Ctrl + 滚轮",  key: "Ctrl + 滚轮",  title: "缩放画廊列数", desc: "调整每行显示列数 (2~12 列)", editable: false },
        { id: "fixedBoardPan",         group: "鼠标与固定交互", scope: "board",   defaultKey: "Space + 拖拽", key: "Space + 拖拽", title: "拖动画布", desc: "按住空格拖动平移；单击空格预览图片", editable: false }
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
        if (s === "global") return ["gallery", "lightbox", "lightbox-video", "board"]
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
