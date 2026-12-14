// TopSearchHud.qml — Monolith Glass 顶部 44px 悬浮长条磨砂搜索 HUD（含双主题滑块与无边框窗控）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: hudRoot

    property Item backdropSource: null
    property Item windowRoot: null
    property bool scrollThrottled: false

    signal omniSubmitted(string query)
    signal omniSaveSmartFolder(string query)
    signal resetBreadcrumb()
    signal openCommandPalette()

    readonly property bool omniFocused: omniBar.inputFocused
    readonly property string omniPendingText: omniBar.pendingText
    readonly property string omniFullQuery: omniBar.fullQueryText()
    readonly property real omniSceneX: {
        const _d = hudRoot.x + hudRoot.width + omniBar.x + omniBar.width
        return (_d !== _d || !hudRoot.windowRoot) ? (hudRoot.x + omniBar.x) : omniBar.mapToItem(hudRoot.windowRoot, 0, 0).x
    }
    readonly property real omniSceneY: {
        const _d = hudRoot.y + hudRoot.height + omniBar.y + omniBar.height
        return (_d !== _d || !hudRoot.windowRoot) ? (hudRoot.y + hudRoot.height) : (omniBar.mapToItem(hudRoot.windowRoot, 0, 0).y + omniBar.height)
    }
    readonly property real omniBarWidth: omniBar.width

    readonly property bool isFiltered: AppShellController.activePage !== "gallery"
        || LibraryController.activeSection !== "all" || LibraryController.minRating > 0
        || LibraryController.activeTagIds.length > 0 || LibraryController.searchActive || LibraryController.similarActive

    readonly property var sectionLabels: ({ smart: "智能集合", orphans: "未分类", untagged: "未打标", trash: "回收站" })
    readonly property string breadcrumbText: {
        if (AppShellController.activePage === "board") {
            const bn = BoardController.boardName === "新建情绪板" ? "新建白板" : BoardController.boardName
            return bn.length > 0 ? ("白板 · " + bn) : "自由白板"
        }
        if (LibraryController.similarActive) return "相似图"
        if (LibraryController.searchActive && LibraryController.activeSection !== "smart") return "检索结果"
        if (hudRoot.sectionLabels[LibraryController.activeSection]) return hudRoot.sectionLabels[LibraryController.activeSection]
        if (LibraryController.activeSection === "folder") {
            const fid = LibraryController.activeFolderId, list = LibraryController.flatFolders
            for (let i = 0; i < list.length; ++i) if (String(list[i].id) === fid) return String(list[i].name)
            return "文件夹"
        }
        if (LibraryController.minRating >= 5) return "五星精选"
        if (LibraryController.activeTagIds.length > 0) return "标签 (" + LibraryController.activeTagIds.length + ")"
        return "全部素材"
    }

    function focusOmniBar(): void { omniBar.focusInput() }
    function blurOmniBar(): void { omniBar.blurInput() }
    function applyOmniHint(insertText: string): void { omniBar.applyHint(insertText) }
    function clearOmniBar(): void { omniBar.clearAll() }

    function syncHitTestRegions(): void {
        if (!hudRoot.windowRoot) return
        AppShellController.setTitleBarHeight(hudRoot.y + hudRoot.height + 4)
        const maxPos = maxBtn.mapToItem(hudRoot.windowRoot, 0, 0)
        AppShellController.setMaximizeButtonRect(maxPos.x, maxPos.y, maxBtn.width, maxBtn.height)

        const items = [leftGroup, omniBar, rightTools, minBtn, closeBtn]
        const rects = [{ x: 0, y: 0, w: Theme.railWidth + (AppShellController.sidebarCollapsed ? 0 : AppShellController.sidebarWidth), h: hudRoot.y + hudRoot.height + 4 }]
        for (let i = 0; i < items.length; ++i) {
            const it = items[i]
            if (!it || !it.visible) continue
            const p = it.mapToItem(hudRoot.windowRoot, 0, 0)
            rects.push({ x: p.x, y: p.y, w: it.width, h: it.height })
        }
        AppShellController.setTitleBarInteractiveRects(rects)
    }

    component HudChipButton: Rectangle {
        id: chipBtn
        property string iconName: ""
        property string tip: ""
        property bool active: false
        property int badgeCount: 0
        signal triggered()

        implicitWidth: chipBtn.badgeCount > 0 ? 48 : 32
        implicitHeight: 32
        radius: Theme.radiusSm
        color: chipBtn.active ? Theme.accentSoft : (chipMouse.pressed ? Theme.bgPressed : (chipMouse.containsMouse ? Theme.bgHover : Theme.bgChip))
        border.width: 1
        border.color: chipBtn.active ? Theme.accentRing : (chipMouse.containsMouse ? Theme.borderStrong : Theme.borderSubtle)
        scale: chipMouse.pressed ? 0.94 : 1.0

        Behavior on color { ColorAnimation { duration: Theme.animMicro } }
        Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }
        Behavior on scale { NumberAnimation { duration: 95; easing.type: Easing.OutCubic } }

        Row {
            anchors.centerIn: parent; spacing: 4
            MIcon {
                anchors.verticalCenter: parent.verticalCenter
                name: chipBtn.iconName; size: 16
                color: chipBtn.active ? Theme.accentText : (chipMouse.containsMouse ? (chipBtn.iconName === "command" ? Theme.accentText : Theme.textPrimary) : Theme.textSecondary)
            }
            MText {
                visible: chipBtn.badgeCount > 0
                anchors.verticalCenter: parent.verticalCenter
                text: String(chipBtn.badgeCount)
                color: Theme.accentText; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis
            }
        }
        MouseArea { id: chipMouse; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: chipBtn.triggered() }
        MTooltip { visible: chipMouse.containsMouse; text: chipBtn.tip }
    }

    component WinCaptionBtn: Rectangle {
        id: capBtn
        property string iconName: ""
        property bool danger: false
        property bool externalHover: false
        signal triggered()
        readonly property bool isHot: capBtn.externalHover || capMouse.containsMouse

        width: 32; height: 30; radius: Theme.radiusSm
        color: capBtn.isHot ? (capBtn.danger ? Theme.closeHover : (capMouse.pressed ? Theme.bgPressed : Theme.bgHover)) : "transparent"
        Behavior on color { ColorAnimation { duration: 90 } }

        MIcon {
            anchors.centerIn: parent; name: capBtn.iconName; size: 14
            color: capBtn.isHot ? (capBtn.danger ? Theme.textOnAccent : Theme.textPrimary) : Theme.textSecondary
        }
        MouseArea { id: capMouse; anchors.fill: parent; hoverEnabled: true; onClicked: capBtn.triggered() }
    }

    implicitHeight: Theme.topHudHeight
    height: Theme.topHudHeight

    onXChanged: syncTimer.restart()
    onYChanged: syncTimer.restart()
    onWidthChanged: syncTimer.restart()
    Component.onCompleted: syncTimer.restart()

    Connections {
        target: AppShellController
        function onWindowStateChanged(): void { syncTimer.restart() }
        function onSidebarChanged(): void { syncTimer.restart() }
    }

    Timer { id: syncTimer; interval: 35; repeat: false; onTriggered: hudRoot.syncHitTestRegions() }

    GlassSurface {
        anchors.fill: parent
        backdropSource: hudRoot.backdropSource
        throttleActive: hudRoot.scrollThrottled
        tintColor: Theme.glassHud
        borderColor: Theme.borderHud
        cornerRadius: Theme.radiusSearch
        enableShadow: true
    }

    RowLayout {
        anchors { fill: parent; leftMargin: 10; rightMargin: 8 }
        spacing: 8

        // 左段：导航历史后退/前进 + 当前路径面包屑胶囊
        RowLayout {
            id: leftGroup
            spacing: 4

            MIconButton { iconName: "arrow-left"; iconSize: 16; buttonSize: 30; enabled: LibraryController.canGoBack; tooltipText: "后退 (Alt+← / 鼠标侧键)"; onClicked: LibraryController.goBack() }
            MIconButton { iconName: "arrow-right"; iconSize: 16; buttonSize: 30; enabled: LibraryController.canGoForward; tooltipText: "前进 (Alt+→ / 鼠标侧键)"; onClicked: LibraryController.goForward() }

            Rectangle {
                implicitWidth: crumbRow.implicitWidth + 16; implicitHeight: 30; radius: Theme.radiusSm
                color: hudRoot.isFiltered ? Theme.accentSoft : Theme.bgChip
                border.width: 1; border.color: hudRoot.isFiltered ? Theme.accentRing : Theme.borderSubtle
                Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }

                RowLayout {
                    id: crumbRow
                    anchors.centerIn: parent; spacing: 6
                    MText {
                        Layout.alignment: Qt.AlignVCenter; Layout.maximumWidth: 132
                        text: hudRoot.breadcrumbText
                        color: hudRoot.isFiltered ? Theme.accentText : Theme.textEmphasis
                        fontSize: Theme.fontSizeMd; fontWeight: Theme.weightEmphasis; elideRight: true
                    }
                    Rectangle {
                        Layout.alignment: Qt.AlignVCenter; visible: hudRoot.isFiltered
                        implicitWidth: 16; implicitHeight: 16; radius: 8
                        color: crumbClearMouse.containsMouse ? Theme.accentRing : "transparent"
                        Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                        MIcon {
                            anchors.centerIn: parent
                            name: "close"; size: 10; color: crumbClearMouse.containsMouse ? Theme.textPrimary : Theme.accentText
                        }
                        MouseArea { id: crumbClearMouse; anchors { fill: parent; margins: -3 } hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: hudRoot.resetBreadcrumb() }
                    }
                }
            }
        }

        // 中段：检索命令行（Omni-Bar）
        OmniBarShell {
            id: omniBar
            Layout.fillWidth: true; Layout.minimumWidth: 220; Layout.maximumWidth: 680; Layout.alignment: Qt.AlignVCenter
            onSubmitted: (q) => hudRoot.omniSubmitted(q)
            onRequestSaveSmartFolder: (q) => hudRoot.omniSaveSmartFolder(q)
        }

        // 弹性拖拽空白区（供 Win32 HTCAPTION 拖动窗口）
        Item { Layout.fillWidth: true; Layout.minimumWidth: 8; implicitHeight: 24 }

        // 右段：多维筛选 + 命令面板 + 色相快筛 + 检查器开关
        RowLayout {
            id: rightTools
            objectName: "topSearchRightTools"
            spacing: 5

            HudChipButton {
                iconName: "filter"
                badgeCount: LibraryController.activeFacetCount
                active: AppShellController.filterBarOpen || LibraryController.activeFacetCount > 0
                tip: "多维视觉筛选条 (F)：格式 / 画幅 / 分辨率 / HDR / CMYK"
                onTriggered: AppShellController.toggleFilterBar()
            }
            HudChipButton { iconName: "command"; tip: "快跳与命令面板 (" + ShortcutRegistry.formatDisplay(ShortcutRegistry.seqCommandPalette) + " / " + ShortcutRegistry.formatDisplay(ShortcutRegistry.seqCommandPaletteAlt) + ")"; onTriggered: hudRoot.openCommandPalette() }
            HudChipButton { iconName: "palette"; active: AppShellController.hueExplorerOpen; tip: "展开 / 收起跨目录色相探索条"; onTriggered: AppShellController.toggleHueExplorer() }
            HudChipButton { iconName: "smart"; active: AiMcpController.chatSidebarOpen; tip: "切换右侧 AI 视觉助手侧边栏（对话整理 / 看图打标 / 白板编排）"; onTriggered: AiMcpController.toggleChatSidebar() }
            HudChipButton { iconName: "inspector"; active: AppShellController.inspectorOpen; tip: "切换右侧属性检查器 (I)"; onTriggered: AppShellController.toggleInspector() }
        }

        Rectangle { implicitWidth: 1; implicitHeight: 18; color: Theme.borderSubtle }

        // 无边框 Windows 11 矢量窗控三键
        Row {
            spacing: 2
            WinCaptionBtn { id: minBtn; iconName: "win-min"; onTriggered: AppShellController.minimizeWindow() }
            WinCaptionBtn { id: maxBtn; iconName: AppShellController.windowMaximized ? "win-restore" : "win-max"; externalHover: AppShellController.maxButtonHovered; onTriggered: AppShellController.toggleMaximizeWindow() }
            WinCaptionBtn { id: closeBtn; iconName: "close"; danger: true; onTriggered: AppShellController.closeWindow() }
        }
    }
}
