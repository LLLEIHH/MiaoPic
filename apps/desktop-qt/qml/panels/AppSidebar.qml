// AppSidebar.qml — Monolith Glass 左侧可调宽抽屉（单实例动态切换：全部素材完整视图 / 各功能图标聚焦视图）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

Item {
    id: sidebarRoot

    property string activeRailTab: "all"

    signal openLibraryManager()
    signal openImportModal()
    signal openDuplicateStudio()
    signal requestCustomFolderColor(string folderId, string folderName, string currentColor)
    signal requestRenameTag(string tagId, string currentName)
    signal requestCreateSmartFolder(string initialQuery)
    signal requestCreateBoard()
    signal requestOpenBoardDetached(string boardId)
    signal requestOpenBoardEmbedded(string boardId)
    signal folderSelected(string folderId)

    property bool dragging: false
    property real previewDragWidth: AppShellController.sidebarWidth
    readonly property bool resizingOrAnimating: sidebarRoot.dragging || sidebarWidthBehaviorAnim.running
    readonly property var quickNavItems: [
        { id: "all", label: "全部素材", icon: "all" },
        { id: "orphans", label: "未分类", icon: "orphans" },
        { id: "fiveStar", label: "五星精选", icon: "star" },
        { id: "untagged", label: "未打标", icon: "tag" },
        { id: "trash", label: "回收站", icon: "trash" }
    ]

    function beginInlineRenameActiveFolder(): bool {
        if (LibraryController.activeSection !== "folder" || LibraryController.activeFolderId.length === 0) return false
        return folderTreePanel.beginInlineRename(LibraryController.activeFolderId)
    }

    function isInlineRenaming(): bool {
        return folderTreePanel.editingFolderId.length > 0 || boardPanel.editingBoardId.length > 0 || smartPanel.editingSmartId.length > 0
    }

    function cancelInlineRename(): void {
        folderTreePanel.cancelInlineRename()
        boardPanel.cancelInlineRename()
        smartPanel.cancelInlineRename()
    }

    component SidebarNavRow: Rectangle {
        id: navRow
        property string iconName: ""
        property color iconColor: navRow.active ? Theme.accentText : (navRowMouse.containsMouse ? Theme.textPrimary : Theme.textSecondary)
        property string label: ""
        property string trailingText: ""
        property bool active: false
        property bool suppressHoverBg: false
        property int rowHeight: 30
        signal triggered()
        signal hoverEntered()
        signal hoverExited()

        Layout.fillWidth: true
        implicitHeight: navRow.rowHeight
        radius: Theme.radiusSm
        color: navRow.active
            ? Theme.accentSoft
            : (navRowMouse.pressed ? Theme.bgPressed : ((navRowMouse.containsMouse && !navRow.suppressHoverBg) ? Theme.bgHover : "transparent"))
        border.width: navRow.active ? 1 : 0
        border.color: Theme.accentRing
        Behavior on color { ColorAnimation { duration: Theme.animMicro } }

        // 活跃态左侧 3px 微强调条
        Rectangle {
            visible: navRow.active
            anchors { left: parent.left; leftMargin: 2; verticalCenter: parent.verticalCenter }
            width: 3; height: 14; radius: 1.5; color: Theme.accent
        }

        RowLayout {
            anchors { fill: parent; leftMargin: 10; rightMargin: 9 }
            spacing: 8
            MIcon { Layout.alignment: Qt.AlignVCenter; Layout.preferredWidth: 16; Layout.preferredHeight: 16; name: navRow.iconName; size: 16; color: navRow.iconColor }
            MText {
                Layout.fillWidth: true; Layout.alignment: Qt.AlignVCenter
                text: navRow.label; color: navRow.active ? Theme.accentText : (navRowMouse.containsMouse ? Theme.textPrimary : Theme.textBody)
                fontSize: Theme.fontSizeMd; fontWeight: navRow.active ? Theme.weightEmphasis : Theme.weightRegular; elideRight: true
            }
            MText {
                visible: navRow.trailingText.length > 0; Layout.alignment: Qt.AlignVCenter
                text: navRow.trailingText; color: navRow.active ? Theme.accentText : Theme.textMuted; fontSize: Theme.fontSizeXs
            }
        }
        MouseArea {
            id: navRowMouse
            anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
            onEntered: navRow.hoverEntered()
            onExited: navRow.hoverExited()
            onClicked: navRow.triggered()
        }
    }

    component SidebarFocusPane: ColumnLayout {
        id: paneRoot
        property string iconName: ""
        property string title: ""
        property string countText: ""
        property string description: ""
        property string actionText: ""
        property bool actionEnabled: true
        signal actionTriggered()

        Layout.fillWidth: true; Layout.fillHeight: true; spacing: 10

        RowLayout {
            Layout.fillWidth: true; Layout.leftMargin: 6; Layout.rightMargin: 6; Layout.topMargin: 2; spacing: 8
            Rectangle {
                implicitWidth: 26; implicitHeight: 26; radius: 7
                color: Theme.accentSoft; border.width: 1; border.color: Theme.accentRing
                MIcon { anchors.centerIn: parent; name: paneRoot.iconName; size: 14; color: Theme.accentText }
            }
            MText { Layout.fillWidth: true; Layout.alignment: Qt.AlignVCenter; text: paneRoot.title; color: Theme.textEmphasis; fontSize: Theme.fontSizeMd; fontWeight: Theme.weightEmphasis; elideRight: true }
            MText { visible: paneRoot.countText.length > 0; Layout.alignment: Qt.AlignVCenter; text: paneRoot.countText; color: Theme.accentText; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis }
        }
        MText { Layout.fillWidth: true; Layout.leftMargin: 8; Layout.rightMargin: 8; text: paneRoot.description; color: Theme.textMuted; fontSize: Theme.fontSizeXs; wrap: true }
        MButton {
            visible: paneRoot.actionText.length > 0
            Layout.fillWidth: true; Layout.leftMargin: 6; Layout.rightMargin: 6
            text: paneRoot.actionText; compact: true; variant: "primary"; enabled: paneRoot.actionEnabled
            onClicked: paneRoot.actionTriggered()
        }
        Item { Layout.fillHeight: true }
    }

    implicitWidth: AppShellController.sidebarCollapsed ? 0 : AppShellController.sidebarWidth
    clip: false
    Behavior on implicitWidth {
        enabled: !sidebarRoot.dragging
        NumberAnimation { id: sidebarWidthBehaviorAnim; duration: Theme.animNormal; easing.type: Easing.OutCubic }
    }

    Rectangle {
        anchors.fill: parent; clip: true; color: Theme.glassDrawer
        Behavior on color { ColorAnimation { duration: Theme.animNormal } }

        MouseArea {
            anchors.fill: parent
            acceptedButtons: Qt.LeftButton
            onPressed: AppShellController.startWindowMove()
        }

        Rectangle {
            anchors { top: parent.top; bottom: parent.bottom; right: parent.right }
            width: 1; color: Theme.borderSubtle
            Behavior on color { ColorAnimation { duration: Theme.animNormal } }
        }

        ColumnLayout {
            anchors { fill: parent; topMargin: 10; leftMargin: 8; rightMargin: 8; bottomMargin: 10 }
            spacing: 7

            LibrarySwitcher {
                onOpenLibraryManager: sidebarRoot.openLibraryManager()
            }

            // 一、快捷入口（仅「全部素材」模式显示，带平滑滑动悬浮胶囊）
            Item {
                id: quickNavWrap
                visible: sidebarRoot.activeRailTab === "all"
                Layout.fillWidth: true
                implicitHeight: quickNavCol.implicitHeight

                property int hoveredIdx: -1
                property int pillIdx: 0
                property bool pillAnimY: false
                readonly property int activeQuickIdx: {
                    if (AppShellController.activePage !== "gallery") return -1
                    if (LibraryController.activeSection === "all" && LibraryController.minRating >= 5) return 2
                    if (LibraryController.activeSection === "all" && LibraryController.minRating === 0) return 0
                    if (LibraryController.activeSection === "orphans") return 1
                    if (LibraryController.activeSection === "untagged") return 3
                    if (LibraryController.activeSection === "trash") return 4
                    return -1
                }

                Timer {
                    id: quickNavLeaveTimer
                    interval: 45
                    repeat: false
                    onTriggered: quickNavWrap.hoveredIdx = -1
                }

                Rectangle {
                    width: parent.width
                    height: 30
                    radius: Theme.radiusSm
                    y: quickNavWrap.pillIdx * (30 + 2)
                    opacity: (quickNavWrap.hoveredIdx >= 0 && quickNavWrap.hoveredIdx !== quickNavWrap.activeQuickIdx) ? 1.0 : 0.0
                    color: Theme.bgHover
                    border.width: 1
                    border.color: Theme.borderSubtle
                    Behavior on y { enabled: quickNavWrap.pillAnimY; NumberAnimation { duration: 115; easing.type: Easing.OutCubic } }
                    Behavior on opacity { NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutQuad } }
                }

                ColumnLayout {
                    id: quickNavCol
                    anchors { left: parent.left; right: parent.right; top: parent.top }
                    spacing: 2

                    Repeater {
                        model: sidebarRoot.quickNavItems
                        delegate: SidebarNavRow {
                            id: navItem
                            required property var modelData
                            required property int index
                            readonly property string nid: String(navItem.modelData.id)

                            suppressHoverBg: true
                            iconName: String(navItem.modelData.icon)
                            label: String(navItem.modelData.label)
                            trailingText: {
                                if (nid === "all") return String(LibraryController.countAll)
                                if (nid === "orphans") return String(LibraryController.countOrphans)
                                if (nid === "untagged") return String(LibraryController.countUntagged)
                                if (nid === "trash") return String(LibraryController.countTrashed)
                                return nid === "fiveStar" ? "5★" : ""
                            }
                            active: {
                                if (AppShellController.activePage !== "gallery") return false
                                if (nid === "fiveStar") return LibraryController.activeSection === "all" && LibraryController.minRating >= 5
                                if (nid === "all") return LibraryController.activeSection === "all" && LibraryController.minRating === 0
                                return LibraryController.activeSection === nid
                            }
                            onHoverEntered: {
                                quickNavLeaveTimer.stop()
                                quickNavWrap.pillAnimY = (quickNavWrap.hoveredIdx >= 0 && quickNavWrap.hoveredIdx !== navItem.index)
                                quickNavWrap.pillIdx = navItem.index
                                quickNavWrap.hoveredIdx = navItem.index
                            }
                            onHoverExited: if (quickNavWrap.hoveredIdx === navItem.index) quickNavLeaveTimer.restart()
                            onTriggered: {
                                AppShellController.activePage = "gallery"
                                if (navItem.nid === "fiveStar") {
                                    LibraryController.selectSection("all")
                                    LibraryController.setMinRating(LibraryController.minRating >= 5 ? 0 : 5)
                                } else {
                                    LibraryController.setMinRating(0)
                                    LibraryController.selectSection(navItem.nid)
                                }
                            }
                        }
                    }
                }
            }

            Rectangle { visible: sidebarRoot.activeRailTab === "all"; Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

            // 二、自由白板
            Flickable {
                id: boardFlick
                visible: sidebarRoot.activeRailTab === "all" || sidebarRoot.activeRailTab === "board"
                Layout.fillWidth: true
                Layout.fillHeight: sidebarRoot.activeRailTab === "board"
                Layout.preferredHeight: sidebarRoot.activeRailTab === "board" ? -1 : Math.min(82, Math.max(36, boardPanel.implicitHeight + 2))
                Layout.maximumHeight: sidebarRoot.activeRailTab === "board" ? 16777215 : 88
                contentHeight: boardPanel.implicitHeight; clip: true; boundsBehavior: Flickable.StopAtBounds
                ScrollBar.vertical: MScrollBar { id: boardVBar; z: 10 }

                MouseArea {
                    x: 0; y: boardFlick.contentY
                    width: boardFlick.width - (boardVBar.visible ? 8 : 0)
                    height: boardFlick.height
                    acceptedButtons: Qt.LeftButton
                    onPressed: AppShellController.startWindowMove()
                }

                BoardSidebarPanel {
                    id: boardPanel
                    width: parent.width - (boardVBar.visible ? 8 : 0)
                    clipBoundsItem: boardFlick
                    onRequestCreateBoard: sidebarRoot.requestCreateBoard()
                    onRequestOpenBoardDetached: (bid) => sidebarRoot.requestOpenBoardDetached(bid)
                    onRequestOpenBoardEmbedded: (bid) => sidebarRoot.requestOpenBoardEmbedded(bid)
                }
            }

            Rectangle { visible: sidebarRoot.activeRailTab === "all"; Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

            // 三、智能文件夹
            Flickable {
                id: smartFlick
                visible: sidebarRoot.activeRailTab === "all"
                Layout.fillWidth: true
                Layout.preferredHeight: Math.min(90, Math.max(36, smartPanel.implicitHeight + 2))
                Layout.maximumHeight: 96
                contentHeight: smartPanel.implicitHeight; clip: true; boundsBehavior: Flickable.StopAtBounds
                ScrollBar.vertical: MScrollBar { id: smartVBar; z: 10 }

                MouseArea {
                    x: 0; y: smartFlick.contentY
                    width: smartFlick.width - (smartVBar.visible ? 8 : 0)
                    height: smartFlick.height
                    acceptedButtons: Qt.LeftButton
                    onPressed: AppShellController.startWindowMove()
                }

                SmartFolderPanel {
                    id: smartPanel
                    width: parent.width - (smartVBar.visible ? 8 : 0)
                    onRequestCreateSmartFolder: (q) => sidebarRoot.requestCreateSmartFolder(q)
                }
            }

            Rectangle { visible: sidebarRoot.activeRailTab === "all"; Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

            // 四、多级可展开文件夹树（共用唯一实例，避免重复焦点竞争）
            FolderTreePanel {
                id: folderTreePanel
                objectName: "folderTreePanel"
                visible: sidebarRoot.activeRailTab === "all" || sidebarRoot.activeRailTab === "folders"
                Layout.fillWidth: true; Layout.fillHeight: true
                onRequestCustomFolderColor: (fid, fname, fcol) => sidebarRoot.requestCustomFolderColor(fid, fname, fcol)
                onFolderSelected: (fid) => sidebarRoot.folderSelected(fid)
            }

            Rectangle { visible: sidebarRoot.activeRailTab === "all"; Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

            // 标签模式顶部快捷入口：未打标素材
            SidebarNavRow {
                visible: sidebarRoot.activeRailTab === "tags"
                iconName: "tag"; label: "未打标素材"; trailingText: String(LibraryController.countUntagged)
                active: LibraryController.activeSection === "untagged"
                onTriggered: {
                    AppShellController.activePage = "gallery"
                    LibraryController.selectSection(LibraryController.activeSection === "untagged" ? "all" : "untagged")
                }
            }

            Rectangle { visible: sidebarRoot.activeRailTab === "tags"; Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

            // 五、高频标签
            Flickable {
                id: tagFlick
                visible: sidebarRoot.activeRailTab === "all" || sidebarRoot.activeRailTab === "tags"
                Layout.fillWidth: true
                Layout.fillHeight: sidebarRoot.activeRailTab === "tags"
                Layout.preferredHeight: sidebarRoot.activeRailTab === "tags" ? -1 : Math.min(120, Math.max(44, tagFilterPanel.implicitHeight + 4))
                Layout.maximumHeight: sidebarRoot.activeRailTab === "tags" ? 16777215 : 128
                contentHeight: tagFilterPanel.implicitHeight; clip: true; boundsBehavior: Flickable.StopAtBounds
                ScrollBar.vertical: MScrollBar { id: tagVBar; z: 10 }

                MouseArea {
                    x: 0; y: tagFlick.contentY
                    width: tagFlick.width - (tagVBar.visible ? 8 : 0)
                    height: tagFlick.height
                    acceptedButtons: Qt.LeftButton
                    onPressed: AppShellController.startWindowMove()
                }

                TagFilterPanel {
                    id: tagFilterPanel
                    width: parent.width - (tagVBar.visible ? 8 : 0)
                    onRequestRenameTag: (tid, curName) => sidebarRoot.requestRenameTag(tid, curName)
                }
            }

            // 模式：星标筛选
            ColumnLayout {
                visible: sidebarRoot.activeRailTab === "stars"
                Layout.fillWidth: true; Layout.fillHeight: true; spacing: 4

                MText { Layout.leftMargin: 8; Layout.bottomMargin: 2; text: "星标筛选"; color: Theme.textEmphasis; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis }

                Repeater {
                    model: [
                        { stars: 5, label: "五星精选" }, { stars: 4, label: "4 星及以上" }, { stars: 3, label: "3 星及以上" },
                        { stars: 2, label: "2 星及以上" }, { stars: 1, label: "1 星及以上" }, { stars: 0, label: "全部星级" }
                    ]
                    delegate: SidebarNavRow {
                        id: starTierRow
                        required property var modelData
                        readonly property int minStars: Number(starTierRow.modelData.stars)
                        rowHeight: 32
                        iconName: minStars > 0 ? "star-filled" : "star"
                        iconColor: active ? Theme.accentText : (minStars > 0 ? Theme.starActive : Theme.textSecondary)
                        label: String(starTierRow.modelData.label)
                        trailingText: minStars > 0 ? (minStars + "★") : ""
                        active: AppShellController.activePage === "gallery" && LibraryController.activeSection === "all" && LibraryController.minRating === minStars
                        onTriggered: { AppShellController.activePage = "gallery"; LibraryController.selectSection("all"); LibraryController.setMinRating(starTierRow.minStars) }
                    }
                }

                MText { Layout.fillWidth: true; Layout.topMargin: 8; Layout.leftMargin: 8; Layout.rightMargin: 8; text: "选中图片按 1–5 评分，按 0 清除。"; color: Theme.textMuted; fontSize: Theme.fontSizeXs; wrap: true }
                Item { Layout.fillHeight: true }
            }

            // 模式：未分类素材 / 重复与相似图清理 / 回收站
            SidebarFocusPane {
                visible: sidebarRoot.activeRailTab === "orphans"
                iconName: "orphans"; title: "未分类"; countText: String(LibraryController.countOrphans)
                description: "尚未归入文件夹的素材，可拖到左侧文件夹或右键分组。"
                actionText: "+ 导入素材"; actionEnabled: LibraryController.libraryOpen && !LibraryController.readOnly
                onActionTriggered: sidebarRoot.openImportModal()
            }
            SidebarFocusPane {
                visible: sidebarRoot.activeRailTab === "duplicates"
                iconName: "duplicates"; title: "去重清理"
                description: "查找完全重复或画面相似的图片，一键保留最高清版本。"
                actionText: "开始扫描"
                onActionTriggered: sidebarRoot.openDuplicateStudio()
            }
            SidebarFocusPane {
                visible: sidebarRoot.activeRailTab === "trash"
                iconName: "trash"; title: "回收站"; countText: String(LibraryController.countTrashed)
                description: "可右键恢复素材，或按 Delete 永久删除。"
            }
        }
    }

    // 侧边抽屉拖拽预览辅助线：拖拽期间仅移动 2px 预览线，松手单次提交真实宽度，杜绝 60Hz 全量瀑布流重排（B#8）
    Rectangle {
        visible: sidebarRoot.dragging
        x: Math.round(sidebarRoot.previewDragWidth) - 1
        anchors { top: parent.top; bottom: parent.bottom }
        width: 2
        z: 40
        color: Theme.accent
        opacity: 0.92
    }

    // 侧边抽屉拖拽宽度手柄（168~360px）
    MouseArea {
        id: resizer
        visible: !AppShellController.sidebarCollapsed
        anchors { top: parent.top; bottom: parent.bottom; right: parent.right }
        width: 5; cursorShape: Qt.SizeHorCursor; hoverEnabled: true

        property real startGlobalX: 0
        property real startWidth: Theme.drawerWidth

        Rectangle {
            anchors { top: parent.top; bottom: parent.bottom; right: parent.right }
            width: resizer.pressed ? 2 : 1
            color: Theme.accent
            opacity: resizer.pressed ? 0.9 : (resizer.containsMouse ? 0.55 : 0.0)
            Behavior on opacity { NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutCubic } }
        }
        onPressed: (m) => {
            sidebarRoot.dragging = true
            startGlobalX = mapToGlobal(m.x, m.y).x
            startWidth = AppShellController.sidebarWidth
            sidebarRoot.previewDragWidth = startWidth
        }
        onPositionChanged: (m) => {
            if (pressed) {
                sidebarRoot.previewDragWidth = Math.max(168, Math.min(360, startWidth + (mapToGlobal(m.x, m.y).x - startGlobalX)))
            }
        }
        onReleased: {
            const committed = Math.round(sidebarRoot.previewDragWidth)
            sidebarRoot.dragging = false
            if (Math.abs(AppShellController.sidebarWidth - committed) >= 1) {
                AppShellController.sidebarWidth = committed
            }
            AppShellController.saveState()
        }
        onCanceled: { sidebarRoot.dragging = false }
    }
}
