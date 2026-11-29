// TopSearchHud.qml — Monolith Glass 顶部 44px 悬浮长条磨砂搜索 HUD（含双主题滑块与无边框窗控）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: hudRoot

    property Item backdropSource: null
    property Item windowRoot: null

    signal omniSubmitted(string query)
    signal omniSaveSmartFolder(string query)
    signal resetBreadcrumb()
    signal openCommandPalette()
    signal openInsightsModal()

    readonly property bool omniFocused: omniBar.inputFocused
    readonly property string omniPendingText: omniBar.pendingText
    readonly property string omniFullQuery: omniBar.fullQueryText()
    readonly property real omniSceneX: {
        const _d = hudRoot.x + hudRoot.width + omniBar.x + omniBar.width
        if (_d !== _d || !hudRoot.windowRoot) return hudRoot.x + omniBar.x
        return omniBar.mapToItem(hudRoot.windowRoot, 0, 0).x
    }
    readonly property real omniSceneY: {
        const _d = hudRoot.y + hudRoot.height + omniBar.y + omniBar.height
        if (_d !== _d || !hudRoot.windowRoot) return hudRoot.y + hudRoot.height
        return omniBar.mapToItem(hudRoot.windowRoot, 0, 0).y + omniBar.height
    }
    readonly property real omniBarWidth: omniBar.width

    readonly property bool isFiltered: AppShellController.activePage !== "gallery"
        || LibraryController.activeSection !== "all"
        || LibraryController.minRating > 0
        || LibraryController.activeTagIds.length > 0
        || LibraryController.searchActive
        || LibraryController.similarActive

    readonly property string breadcrumbText: {
        if (AppShellController.activePage === "board") {
            const bn = BoardController.boardName === "新建情绪板" ? "新建白板" : BoardController.boardName
            return bn.length > 0 ? ("白板 · " + bn) : "自由白板"
        }
        if (LibraryController.similarActive) return "相似图"
        if (LibraryController.searchActive && LibraryController.activeSection !== "smart") return "检索结果"
        if (LibraryController.activeSection === "smart") return "智能集合"
        if (LibraryController.activeSection === "orphans") return "未分类"
        if (LibraryController.activeSection === "untagged") return "未打标"
        if (LibraryController.activeSection === "trash") return "回收站"
        if (LibraryController.activeSection === "folder") {
            const fid = LibraryController.activeFolderId
            const list = LibraryController.flatFolders
            for (let i = 0; i < list.length; ++i) {
                if (String(list[i].id) === fid) return String(list[i].name)
            }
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
        const rects = [
            // 左侧 48px 导轨 + 抽屉顶缘交互区保留点击事件
            { x: 0, y: 0, w: Theme.railWidth + (AppShellController.sidebarCollapsed ? 0 : AppShellController.sidebarWidth), h: hudRoot.y + hudRoot.height + 4 }
        ]
        for (let i = 0; i < items.length; ++i) {
            const it = items[i]
            if (!it || !it.visible) continue
            const p = it.mapToItem(hudRoot.windowRoot, 0, 0)
            rects.push({ x: p.x, y: p.y, w: it.width, h: it.height })
        }
        AppShellController.setTitleBarInteractiveRects(rects)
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

    Timer {
        id: syncTimer
        interval: 35
        repeat: false
        onTriggered: hudRoot.syncHitTestRegions()
    }

    GlassSurface {
        anchors.fill: parent
        backdropSource: hudRoot.backdropSource
        tintColor: Theme.glassHud
        borderColor: Theme.borderHud
        cornerRadius: Theme.radiusSearch
        enableShadow: true
    }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: 10
        anchors.rightMargin: 8
        spacing: 8

        // 左段：导航历史后退/前进 + 当前路径面包屑胶囊（点击 × 回到全部素材）
        RowLayout {
            id: leftGroup
            spacing: 4

            Rectangle {
                implicitWidth: 30
                implicitHeight: 30
                radius: Theme.radiusSm
                color: backMouse.containsMouse && LibraryController.canGoBack ? Theme.bgHover : "transparent"
                opacity: LibraryController.canGoBack ? 1.0 : 0.35

                MIcon {
                    anchors.centerIn: parent
                    name: "arrow-left"
                    size: 15
                    color: Theme.textSecondary
                }
                MouseArea {
                    id: backMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    enabled: LibraryController.canGoBack
                    cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                    onClicked: LibraryController.goBack()
                }
                MTooltip { visible: backMouse.containsMouse; text: "后退 (Alt+← / 鼠标侧键)" }
            }

            Rectangle {
                implicitWidth: 30
                implicitHeight: 30
                radius: Theme.radiusSm
                color: fwdMouse.containsMouse && LibraryController.canGoForward ? Theme.bgHover : "transparent"
                opacity: LibraryController.canGoForward ? 1.0 : 0.35

                MIcon {
                    anchors.centerIn: parent
                    name: "arrow-right"
                    size: 15
                    color: Theme.textSecondary
                }
                MouseArea {
                    id: fwdMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    enabled: LibraryController.canGoForward
                    cursorShape: enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
                    onClicked: LibraryController.goForward()
                }
                MTooltip { visible: fwdMouse.containsMouse; text: "前进 (Alt+→ / 鼠标侧键)" }
            }

            Rectangle {
                id: crumbPill
                implicitWidth: crumbRow.implicitWidth + 16
                implicitHeight: 30
                radius: Theme.radiusSm
                color: hudRoot.isFiltered ? Theme.accentSoft : Theme.bgChip
                border.width: 1
                border.color: hudRoot.isFiltered ? Theme.accentRing : Theme.borderSubtle

                RowLayout {
                    id: crumbRow
                    anchors.centerIn: parent
                    spacing: 6

                    MText {
                        Layout.alignment: Qt.AlignVCenter
                        text: hudRoot.breadcrumbText
                        color: hudRoot.isFiltered ? Theme.accentText : Theme.textPrimary
                        fontSize: Theme.fontSizeSm
                        fontWeight: hudRoot.isFiltered ? Theme.weightDemibold : Theme.weightRegular
                        Layout.maximumWidth: 132
                        elideRight: true
                    }

                    MIcon {
                        Layout.alignment: Qt.AlignVCenter
                        visible: hudRoot.isFiltered
                        name: "close"
                        size: 11
                        color: crumbClearMouse.containsMouse ? Theme.textPrimary : Theme.accentText

                        MouseArea {
                            id: crumbClearMouse
                            anchors.fill: parent
                            anchors.margins: -5
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: hudRoot.resetBreadcrumb()
                        }
                    }
                }
            }
        }

        // 中段：检索命令行（Omni-Bar，内嵌 Rust 检索耗时 + 快捷键标）
        OmniBarShell {
            id: omniBar
            Layout.fillWidth: true
            Layout.minimumWidth: 220
            Layout.maximumWidth: 680
            Layout.alignment: Qt.AlignVCenter
            onSubmitted: (q) => hudRoot.omniSubmitted(q)
            onRequestSaveSmartFolder: (q) => hudRoot.omniSaveSmartFolder(q)
        }

        // 弹性拖拽空白区（供 Win32 HTCAPTION 拖动窗口 / 双击最大化，宽屏下自动撑开以确保右段工具与窗控始终贴右不动）
        Item {
            Layout.fillWidth: true
            Layout.minimumWidth: 8
            implicitHeight: 24
        }

        // 右段：多维筛选 + 命令面板 + 色相快筛 + 检查器开关 + Win11 窗控三键
        RowLayout {
            id: rightTools
            objectName: "topSearchRightTools"
            spacing: 5

            // 多维视觉分面筛选条开关 (F)
            Rectangle {
                implicitWidth: LibraryController.activeFacetCount > 0 ? 48 : 32
                implicitHeight: 32
                radius: Theme.radiusSm
                color: (AppShellController.filterBarOpen || LibraryController.activeFacetCount > 0)
                    ? Theme.accentSoft
                    : (filterBarMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
                border.width: 1
                border.color: (AppShellController.filterBarOpen || LibraryController.activeFacetCount > 0)
                    ? Theme.accentRing : Theme.borderSubtle

                Row {
                    anchors.centerIn: parent
                    spacing: 4
                    MIcon {
                        anchors.verticalCenter: parent.verticalCenter
                        name: "filter"
                        size: 16
                        color: (AppShellController.filterBarOpen || LibraryController.activeFacetCount > 0)
                            ? Theme.accentText : Theme.textSecondary
                    }
                    Text {
                        visible: LibraryController.activeFacetCount > 0
                        anchors.verticalCenter: parent.verticalCenter
                        text: String(LibraryController.activeFacetCount)
                        color: Theme.accentText
                        font.family: Theme.fontMono
                        font.pixelSize: 11
                        font.weight: Font.DemiBold
                    }
                }

                MouseArea {
                    id: filterBarMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: AppShellController.toggleFilterBar()
                }
                MTooltip {
                    visible: filterBarMouse.containsMouse
                    text: "多维视觉筛选条 (F)：格式 / 画幅 / 分辨率 / HDR / CMYK"
                }
            }

            // 命令面板与快跳入口 (Ctrl+P / J)
            Rectangle {
                implicitWidth: 32
                implicitHeight: 32
                radius: Theme.radiusSm
                color: cmdMouse.containsMouse ? Theme.bgHover : Theme.bgChip
                border.width: 1
                border.color: Theme.borderSubtle

                MIcon {
                    anchors.centerIn: parent
                    name: "command"
                    size: 16
                    color: cmdMouse.containsMouse ? Theme.accentText : Theme.textSecondary
                }
                MouseArea {
                    id: cmdMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: hudRoot.openCommandPalette()
                }
                MTooltip {
                    visible: cmdMouse.containsMouse
                    text: "快跳与命令面板 (Ctrl+P / J)"
                }
            }

            // 色相快筛按钮
            Rectangle {
                implicitWidth: 32
                implicitHeight: 32
                radius: Theme.radiusSm
                color: AppShellController.hueExplorerOpen
                    ? Theme.accentSoft
                    : (hueMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
                border.width: 1
                border.color: AppShellController.hueExplorerOpen ? Theme.accentRing : Theme.borderSubtle

                MIcon {
                    anchors.centerIn: parent
                    name: "palette"
                    size: 16
                    color: AppShellController.hueExplorerOpen ? Theme.accentText : Theme.textSecondary
                }

                MouseArea {
                    id: hueMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: AppShellController.toggleHueExplorer()
                }
                MTooltip {
                    visible: hueMouse.containsMouse
                    text: "展开 / 收起跨目录色相探索条"
                }
            }

            // 检查器开关 (I)
            Rectangle {
                implicitWidth: 32
                implicitHeight: 32
                radius: Theme.radiusSm
                color: AppShellController.inspectorOpen
                    ? Theme.accentSoft
                    : (inspToggleMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
                border.width: 1
                border.color: AppShellController.inspectorOpen ? Theme.accentRing : Theme.borderSubtle

                MIcon {
                    anchors.centerIn: parent
                    name: "inspector"
                    size: 16
                    color: AppShellController.inspectorOpen ? Theme.accentText : Theme.textSecondary
                }

                MouseArea {
                    id: inspToggleMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: AppShellController.toggleInspector()
                }
                MTooltip {
                    visible: inspToggleMouse.containsMouse
                    text: "切换右侧悬浮玻璃检查器 (I)"
                }
            }
        }

        // 窗控分割线
        Rectangle {
            implicitWidth: 1
            implicitHeight: 18
            color: Theme.borderSubtle
        }

        // 无边框 Windows 11 矢量窗控三键（最小化 / 最大化 Snap Layout / 关闭）
        Row {
            spacing: 2

            Rectangle {
                id: minBtn
                width: 32
                height: 30
                radius: Theme.radiusSm
                color: minMouse.containsMouse ? Theme.bgHover : "transparent"

                MIcon {
                    anchors.centerIn: parent
                    name: "win-min"
                    size: 13
                    color: minMouse.containsMouse ? Theme.textPrimary : Theme.textSecondary
                }
                MouseArea {
                    id: minMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    onClicked: AppShellController.minimizeWindow()
                }
            }

            Rectangle {
                id: maxBtn
                width: 32
                height: 30
                radius: Theme.radiusSm
                color: (AppShellController.maxButtonHovered || maxMouse.containsMouse)
                    ? Theme.bgHover : "transparent"

                MIcon {
                    anchors.centerIn: parent
                    name: AppShellController.windowMaximized ? "win-restore" : "win-max"
                    size: 13
                    color: (AppShellController.maxButtonHovered || maxMouse.containsMouse)
                        ? Theme.textPrimary : Theme.textSecondary
                }
                MouseArea {
                    id: maxMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    onClicked: AppShellController.toggleMaximizeWindow()
                }
            }

            Rectangle {
                id: closeBtn
                width: 32
                height: 30
                radius: Theme.radiusSm
                color: closeMouse.containsMouse ? Theme.closeHover : "transparent"

                MIcon {
                    anchors.centerIn: parent
                    name: "close"
                    size: 13
                    color: closeMouse.containsMouse ? Theme.textOnAccent : Theme.textSecondary
                }
                MouseArea {
                    id: closeMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    onClicked: AppShellController.closeWindow()
                }
            }
        }
    }
}
