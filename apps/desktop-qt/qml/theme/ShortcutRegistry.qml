// ShortcutRegistry.qml — 全局快捷键单一真相源（供 Main.qml 真实绑定与偏好设置快捷键速查表共用，杜绝漂移）
pragma Singleton
pragma ComponentBehavior: Bound

import QtQuick

QtObject {
    id: registry

    // ---- 全局 / 导航 ----
    readonly property string seqCommandPalette: "Ctrl+P"
    readonly property string seqCommandPaletteAlt: "J"
    readonly property string seqSearchFocus: "Ctrl+K"
    readonly property string seqSearchFocusAlt: "/"
    readonly property string seqNavBack: "Alt+Left"
    readonly property string seqNavForward: "Alt+Right"
    readonly property string seqToggleTheme: "T"
    readonly property string seqToggleSidebar: "B"
    readonly property string seqToggleSidebarAlt: "["
    readonly property string seqToggleInspector: "I"
    readonly property string seqToggleFilterBar: "F"
    readonly property string seqEscape: "Escape"

    // ---- 画廊选择 / 编辑 / 传输 ----
    readonly property string seqCopyBitmap: "Ctrl+C"
    readonly property string seqPasteImport: "Ctrl+V"
    readonly property string seqSelectAll: "Ctrl+A"
    readonly property string seqExportSelected: "Ctrl+E"
    readonly property string seqRename: "F2"
    readonly property string seqDelete: "Delete"
    readonly property string seqSystemTrash: "Shift+Delete"
    readonly property string seqOpenLightbox: "Space"
    readonly property string seqRate0: "0"
    readonly property string seqRate1: "1"
    readonly property string seqRate2: "2"
    readonly property string seqRate3: "3"
    readonly property string seqRate4: "4"
    readonly property string seqRate5: "5"

    // ---- 灯箱预览 ----
    readonly property string seqLightboxPrev: "Left"
    readonly property string seqLightboxNext: "Right"
    readonly property string seqLightboxMirrorX: "H"
    readonly property string seqLightboxMirrorY: "Shift+H"
    readonly property string seqLightboxRotateCw: "R"
    readonly property string seqLightboxRotateCcw: "Shift+R"
    readonly property string seqLightboxGrid: "G"
    readonly property string seqLightboxGrayscale: "V"
    readonly property string seqLightboxEyedropper: "C"
    readonly property string seqLightboxAnnotate: "A"
    readonly property string seqLightboxSlideshow: "P"
    readonly property string seqLightboxLockZoom: "L"

    // ---- 自由白板 ----
    readonly property string seqBoardUndo: "Ctrl+Z"
    readonly property string seqBoardRedo: "Ctrl+Shift+Z"
    readonly property string seqBoardRedoAlt: "Ctrl+Y"

    // 由上方绑定常量直接组装的快捷键帮助清单，保证显示与实际行为 100% 一致
    readonly property var helpEntries: [
        {
            key: seqCommandPalette + " / " + seqCommandPaletteAlt,
            desc: "打开全局快跳与命令面板（秒跳文件夹 / 标签 / 白板 / 工具）"
        },
        {
            key: seqSearchFocus + " / " + seqSearchFocusAlt,
            desc: "聚焦顶部悬浮搜索 HUD 并展开高级语法与色相气泡"
        },
        {
            key: seqToggleFilterBar,
            desc: "画廊：展开多维视觉筛选条 · 灯箱：切换底部胶片条"
        },
        {
            key: "Alt+← / →",
            desc: "浏览历史后退 / 前进（同步支持鼠标侧键）"
        },
        {
            key: seqToggleTheme,
            desc: "零抖动热切换 亮室浅色 / 暗房深色 主题"
        },
        {
            key: seqToggleSidebar + " / " + seqToggleSidebarAlt + " / " + seqToggleInspector,
            desc: "画廊：折叠左侧抽屉（灯箱按 B 切换画布背景） / 切换属性检查器"
        },
        {
            key: seqOpenLightbox + " / 双击",
            desc: "0ms 打开或关闭全屏灯箱预览（支持多画布背景与真 HDR 直出）"
        },
        {
            key: "← / → · " + seqRate0 + " / " + seqRate1,
            desc: "灯箱：上一张 / 下一张 · 0 自适应视口 / 1 原始 100% 像素尺寸"
        },
        {
            key: seqLightboxGrid + " / " + seqLightboxGrayscale + " / " + seqLightboxEyedropper + " / " + seqLightboxAnnotate,
            desc: "灯箱：构图参考线 / 灰阶明度检视 / 像素吸管 / 图钉批注"
        },
        {
            key: seqLightboxRotateCw + " / " + seqLightboxMirrorX + " / " + seqLightboxSlideshow + " / " + seqLightboxLockZoom,
            desc: "灯箱：旋转 90°（Shift 逆转）/ 镜像（Shift 垂直）/ 幻灯片 / 锁定缩放"
        },
        {
            key: "Ctrl + 滚轮",
            desc: "画廊实时缩放列数密度（2~12 列无缝重排）"
        },
        {
            key: seqRate0 + "~" + seqRate5 + " / " + seqRename,
            desc: "画廊：快速评星（0 清零） / 文件夹内联重命名或素材批量重命名"
        },
        {
            key: seqSelectAll + " · " + seqCopyBitmap + " / " + seqPasteImport + " / " + seqExportSelected,
            desc: "全选当前画廊 · 复制位图 / 粘贴图片入库 / 导出选中原图"
        },
        {
            key: seqDelete + " / " + seqSystemTrash,
            desc: "画廊移入回收站或移除索引（Shift 移入系统回收站） / 白板删除选中节点"
        },
        {
            key: seqBoardUndo + " / " + seqBoardRedo + " / " + seqBoardRedoAlt,
            desc: "自由白板：撤销 / 重做（按住 Space 拖拽平移画布）"
        },
        {
            key: seqEscape,
            desc: "关闭顶层弹窗、退出灯箱、取消编辑或清空多选"
        }
    ]
}
