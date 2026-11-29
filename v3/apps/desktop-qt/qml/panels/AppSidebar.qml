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
    signal openSyncModal()
    signal openDuplicateStudio()
    signal requestCreateFolder(string parentId)
    signal requestRenameFolder(string folderId, string currentName)
    signal requestRenameTag(string tagId, string currentName)
    signal requestCreateSmartFolder(string initialQuery)
    signal requestRenameSmartFolder(string id, string currentName)
    signal requestCreateBoard()
    signal requestRenameBoard(string boardId, string currentName)
    signal folderSelected(string folderId)

    property bool dragging: false

    function beginInlineRenameActiveFolder(): bool {
        if (LibraryController.activeSection !== "folder" || LibraryController.activeFolderId.length === 0) {
            return false
        }
        return folderTreePanel.beginInlineRename(LibraryController.activeFolderId)
    }

    function isInlineRenaming(): bool {
        return folderTreePanel.editingFolderId.length > 0
            || boardPanel.editingBoardId.length > 0
            || smartPanel.editingSmartId.length > 0
    }

    function cancelInlineRename(): void {
        folderTreePanel.cancelInlineRename()
        boardPanel.cancelInlineRename()
        smartPanel.cancelInlineRename()
    }

    implicitWidth: AppShellController.sidebarCollapsed ? 0 : AppShellController.sidebarWidth
    clip: true

    Behavior on implicitWidth {
        enabled: !sidebarRoot.dragging
        NumberAnimation { duration: Theme.animNormal; easing.type: Easing.OutCubic }
    }

    Rectangle {
        anchors.fill: parent
        color: Theme.glassDrawer

        Behavior on color { ColorAnimation { duration: Theme.animNormal } }

        // 右侧 1px 细腻分割线
        Rectangle {
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            anchors.right: parent.right
            width: 1
            color: Theme.borderSubtle
            Behavior on color { ColorAnimation { duration: Theme.animNormal } }
        }

        ColumnLayout {
            anchors.fill: parent
            anchors.topMargin: 10
            anchors.leftMargin: 8
            anchors.rightMargin: 8
            anchors.bottomMargin: 10
            spacing: 7

            // 顶部极简素材库区块（○ 素材库名   ⇄ 点击进入素材库管理窗口）
            LibrarySwitcher {
                onOpenLibraryManager: sidebarRoot.openLibraryManager()
                onOpenImportModal: sidebarRoot.openImportModal()
                onOpenSyncModal: sidebarRoot.openSyncModal()
            }

            // 一、快捷入口（仅「全部素材」模式显示，无冗余「快速视图」标题）
            ColumnLayout {
                visible: sidebarRoot.activeRailTab === "all"
                Layout.fillWidth: true
                spacing: 2

                Repeater {
                    model: [
                        { id: "all", label: "全部素材", icon: "all", count: LibraryController.countAll },
                        { id: "orphans", label: "未分类", icon: "orphans", count: LibraryController.countOrphans },
                        { id: "fiveStar", label: "五星精选", icon: "star", count: -1 },
                        { id: "untagged", label: "未打标", icon: "tag", count: LibraryController.countUntagged },
                        { id: "trash", label: "回收站", icon: "trash", count: LibraryController.countTrashed }
                    ]
                    delegate: Rectangle {
                        id: navItem
                        required property var modelData
                        readonly property string nid: String(navItem.modelData.id)
                        readonly property bool active: {
                            if (AppShellController.activePage !== "gallery") return false
                            if (nid === "fiveStar") return LibraryController.activeSection === "all" && LibraryController.minRating >= 5
                            if (nid === "all") return LibraryController.activeSection === "all" && LibraryController.minRating === 0
                            return LibraryController.activeSection === nid
                        }

                        Layout.fillWidth: true
                        implicitHeight: 30
                        radius: Theme.radiusSm
                        color: navItem.active ? Theme.accentSoft : (navMouse.containsMouse ? Theme.bgHover : "transparent")

                        Behavior on color { ColorAnimation { duration: Theme.animFast } }

                        RowLayout {
                            anchors.fill: parent
                            anchors.leftMargin: 8
                            anchors.rightMargin: 8
                            spacing: 8

                            MIcon {
                                Layout.alignment: Qt.AlignVCenter
                                Layout.preferredWidth: 16
                                Layout.preferredHeight: 16
                                name: String(navItem.modelData.icon)
                                size: 16
                                color: navItem.active ? Theme.accentText : Theme.textSecondary
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.alignment: Qt.AlignVCenter
                                text: String(navItem.modelData.label)
                                color: navItem.active ? Theme.accentText : Theme.textPrimary
                                fontSize: Theme.fontSizeSm
                                fontWeight: navItem.active ? Theme.weightDemibold : Theme.weightRegular
                                elideRight: true
                            }
                            Text {
                                Layout.alignment: Qt.AlignVCenter
                                verticalAlignment: Text.AlignVCenter
                                visible: Number(navItem.modelData.count) >= 0
                                text: String(navItem.modelData.count)
                                color: navItem.active ? Theme.accentText : Theme.textMuted
                                font.family: Theme.fontMono
                                font.pixelSize: 11
                                font.weight: navItem.active ? Font.DemiBold : Font.Light
                            }
                            Text {
                                Layout.alignment: Qt.AlignVCenter
                                verticalAlignment: Text.AlignVCenter
                                visible: navItem.nid === "fiveStar"
                                text: "5★"
                                color: navItem.active ? Theme.accentText : Theme.textMuted
                                font.family: Theme.fontMono
                                font.pixelSize: 11
                                font.weight: navItem.active ? Font.DemiBold : Font.Light
                            }
                        }

                        MouseArea {
                            id: navMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: {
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

            // 二、自由白板（「全部素材」紧凑展示；「自由画板」模式全高展开）
            Flickable {
                visible: sidebarRoot.activeRailTab === "all" || sidebarRoot.activeRailTab === "board"
                Layout.fillWidth: true
                Layout.fillHeight: sidebarRoot.activeRailTab === "board"
                Layout.preferredHeight: sidebarRoot.activeRailTab === "board"
                    ? -1
                    : Math.min(82, Math.max(36, boardPanel.implicitHeight + 2))
                Layout.maximumHeight: sidebarRoot.activeRailTab === "board" ? 16777215 : 88
                contentHeight: boardPanel.implicitHeight
                clip: true
                boundsBehavior: Flickable.StopAtBounds
                ScrollBar.vertical: MScrollBar { id: boardVBar }

                BoardSidebarPanel {
                    id: boardPanel
                    width: parent.width - (boardVBar.visible ? 8 : 0)
                    onRequestCreateBoard: sidebarRoot.requestCreateBoard()
                    onRequestRenameBoard: (bid, cur) => sidebarRoot.requestRenameBoard(bid, cur)
                }
            }

            Rectangle { visible: sidebarRoot.activeRailTab === "all"; Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

            // 三、智能集合（仅「全部素材」模式显示）
            Flickable {
                visible: sidebarRoot.activeRailTab === "all"
                Layout.fillWidth: true
                Layout.preferredHeight: Math.min(90, Math.max(36, smartPanel.implicitHeight + 2))
                Layout.maximumHeight: 96
                contentHeight: smartPanel.implicitHeight
                clip: true
                boundsBehavior: Flickable.StopAtBounds
                ScrollBar.vertical: MScrollBar { id: smartVBar }

                SmartFolderPanel {
                    id: smartPanel
                    width: parent.width - (smartVBar.visible ? 8 : 0)
                    onRequestCreateSmartFolder: (q) => sidebarRoot.requestCreateSmartFolder(q)
                    onRequestRenameSmartFolder: (id, cur) => sidebarRoot.requestRenameSmartFolder(id, cur)
                }
            }

            Rectangle { visible: sidebarRoot.activeRailTab === "all"; Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

            // 四、多级可展开文件夹树（「全部素材」和「分类文件夹」共用唯一实例，避免重复焦点竞争）
            FolderTreePanel {
                id: folderTreePanel
                objectName: "folderTreePanel"
                visible: sidebarRoot.activeRailTab === "all" || sidebarRoot.activeRailTab === "folders"
                Layout.fillWidth: true
                Layout.fillHeight: true
                onRequestCreateFolder: (parentId) => sidebarRoot.requestCreateFolder(parentId)
                onRequestRenameFolder: (fid, curName) => sidebarRoot.requestRenameFolder(fid, curName)
                onFolderSelected: (fid) => sidebarRoot.folderSelected(fid)
            }

            Rectangle { visible: sidebarRoot.activeRailTab === "all"; Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

            // 标签模式顶部快捷入口：未打标素材
            Rectangle {
                id: untaggedQuickRow
                visible: sidebarRoot.activeRailTab === "tags"
                Layout.fillWidth: true
                implicitHeight: 30
                radius: Theme.radiusSm
                readonly property bool isUntagged: LibraryController.activeSection === "untagged"
                color: untaggedQuickRow.isUntagged ? Theme.accentSoft : (untaggedMouse.containsMouse ? Theme.bgHover : "transparent")

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 8
                    anchors.rightMargin: 8
                    spacing: 8

                    MIcon {
                        Layout.alignment: Qt.AlignVCenter
                        Layout.preferredWidth: 16
                        Layout.preferredHeight: 16
                        name: "tag"
                        size: 16
                        color: untaggedQuickRow.isUntagged ? Theme.accentText : Theme.textSecondary
                    }
                    MText {
                        Layout.fillWidth: true
                        Layout.alignment: Qt.AlignVCenter
                        text: "未打标素材"
                        color: untaggedQuickRow.isUntagged ? Theme.accentText : Theme.textPrimary
                        fontSize: Theme.fontSizeSm
                        fontWeight: untaggedQuickRow.isUntagged ? Theme.weightDemibold : Theme.weightRegular
                    }
                    Text {
                        Layout.alignment: Qt.AlignVCenter
                        verticalAlignment: Text.AlignVCenter
                        text: String(LibraryController.countUntagged)
                        color: untaggedQuickRow.isUntagged ? Theme.accentText : Theme.textMuted
                        font.family: Theme.fontMono
                        font.pixelSize: 11
                        font.weight: untaggedQuickRow.isUntagged ? Font.DemiBold : Font.Light
                    }
                }

                MouseArea {
                    id: untaggedMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: {
                        AppShellController.activePage = "gallery"
                        LibraryController.selectSection(untaggedQuickRow.isUntagged ? "all" : "untagged")
                    }
                }
            }

            Rectangle { visible: sidebarRoot.activeRailTab === "tags"; Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

            // 五、高频标签（「全部素材」紧凑展示；「标签」模式全高展开）
            Flickable {
                visible: sidebarRoot.activeRailTab === "all" || sidebarRoot.activeRailTab === "tags"
                Layout.fillWidth: true
                Layout.fillHeight: sidebarRoot.activeRailTab === "tags"
                Layout.preferredHeight: sidebarRoot.activeRailTab === "tags"
                    ? -1
                    : Math.min(120, Math.max(44, tagFilterPanel.implicitHeight + 4))
                Layout.maximumHeight: sidebarRoot.activeRailTab === "tags" ? 16777215 : 128
                contentHeight: tagFilterPanel.implicitHeight
                clip: true
                boundsBehavior: Flickable.StopAtBounds
                ScrollBar.vertical: MScrollBar { id: tagVBar }

                TagFilterPanel {
                    id: tagFilterPanel
                    width: parent.width - (tagVBar.visible ? 8 : 0)
                    onRequestRenameTag: (tid, curName) => sidebarRoot.requestRenameTag(tid, curName)
                }
            }

            // 模式：星标筛选
            ColumnLayout {
                visible: sidebarRoot.activeRailTab === "stars"
                Layout.fillWidth: true
                Layout.fillHeight: true
                spacing: 4

                MText {
                    Layout.leftMargin: 8
                    Layout.bottomMargin: 2
                    text: "星标筛选"
                    color: Theme.textMuted
                    fontSize: 11
                    fontWeight: Theme.weightDemibold
                }

                Repeater {
                    model: [
                        { stars: 5, label: "五星精选" },
                        { stars: 4, label: "4 星及以上" },
                        { stars: 3, label: "3 星及以上" },
                        { stars: 2, label: "2 星及以上" },
                        { stars: 1, label: "1 星及以上" },
                        { stars: 0, label: "全部星级" }
                    ]
                    delegate: Rectangle {
                        id: starTierRow
                        required property var modelData
                        readonly property int minStars: Number(starTierRow.modelData.stars)
                        readonly property bool active: AppShellController.activePage === "gallery"
                            && LibraryController.activeSection === "all"
                            && LibraryController.minRating === minStars

                        Layout.fillWidth: true
                        implicitHeight: 32
                        radius: Theme.radiusSm
                        color: starTierRow.active ? Theme.accentSoft : (stMouse.containsMouse ? Theme.bgHover : "transparent")

                        RowLayout {
                            anchors.fill: parent
                            anchors.leftMargin: 8
                            anchors.rightMargin: 8
                            spacing: 8

                            MIcon {
                                Layout.alignment: Qt.AlignVCenter
                                Layout.preferredWidth: 16
                                Layout.preferredHeight: 16
                                name: starTierRow.minStars > 0 ? "star-filled" : "star"
                                size: 16
                                color: starTierRow.active
                                    ? Theme.accentText
                                    : (starTierRow.minStars > 0 ? Theme.starActive : Theme.textSecondary)
                            }
                            MText {
                                Layout.fillWidth: true
                                Layout.alignment: Qt.AlignVCenter
                                text: String(starTierRow.modelData.label)
                                color: starTierRow.active ? Theme.accentText : Theme.textPrimary
                                fontSize: Theme.fontSizeSm
                                fontWeight: starTierRow.active ? Theme.weightDemibold : Theme.weightRegular
                                elideRight: true
                            }
                            Text {
                                Layout.alignment: Qt.AlignVCenter
                                verticalAlignment: Text.AlignVCenter
                                visible: starTierRow.minStars > 0
                                text: starTierRow.minStars + "★"
                                color: starTierRow.active ? Theme.accentText : Theme.textMuted
                                font.family: Theme.fontMono
                                font.pixelSize: 11
                                font.weight: starTierRow.active ? Font.DemiBold : Font.Light
                            }
                        }

                        MouseArea {
                            id: stMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: {
                                AppShellController.activePage = "gallery"
                                LibraryController.selectSection("all")
                                LibraryController.setMinRating(starTierRow.minStars)
                            }
                        }
                    }
                }

                MText {
                    Layout.fillWidth: true
                    Layout.topMargin: 8
                    Layout.leftMargin: 8
                    Layout.rightMargin: 8
                    text: "选中素材后可按数字键 1–5 快速评星，按 0 清零。"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightLight
                    wrap: true
                }

                Item { Layout.fillHeight: true }
            }

            // 模式：未分类素材
            ColumnLayout {
                visible: sidebarRoot.activeRailTab === "orphans"
                Layout.fillWidth: true
                Layout.fillHeight: true
                spacing: 10

                RowLayout {
                    Layout.fillWidth: true
                    Layout.leftMargin: 8
                    Layout.rightMargin: 8
                    spacing: 6

                    MIcon { Layout.alignment: Qt.AlignVCenter; Layout.preferredWidth: 16; Layout.preferredHeight: 16; name: "orphans"; size: 16; color: Theme.accentText }
                    MText {
                        Layout.fillWidth: true
                        Layout.alignment: Qt.AlignVCenter
                        text: "未分类素材"
                        color: Theme.textPrimary
                        fontSize: Theme.fontSizeSm
                        fontWeight: Theme.weightDemibold
                    }
                    Text {
                        Layout.alignment: Qt.AlignVCenter
                        verticalAlignment: Text.AlignVCenter
                        text: String(LibraryController.countOrphans)
                        color: Theme.accentText
                        font.family: Theme.fontMono
                        font.pixelSize: 12
                        font.weight: Font.DemiBold
                    }
                }

                MText {
                    Layout.fillWidth: true
                    Layout.leftMargin: 8
                    Layout.rightMargin: 8
                    text: "此处展示尚未归入任何文件夹的素材。可在右侧属性检查器或右键菜单中快速分组归类。"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightLight
                    wrap: true
                }

                MButton {
                    Layout.fillWidth: true
                    Layout.leftMargin: 6
                    Layout.rightMargin: 6
                    text: "+ 导入素材"
                    compact: true
                    variant: "primary"
                    enabled: LibraryController.libraryOpen && !LibraryController.readOnly
                    onClicked: sidebarRoot.openImportModal()
                }

                Item { Layout.fillHeight: true }
            }

            // 模式：重复与相似图清理
            ColumnLayout {
                visible: sidebarRoot.activeRailTab === "duplicates"
                Layout.fillWidth: true
                Layout.fillHeight: true
                spacing: 10

                RowLayout {
                    Layout.fillWidth: true
                    Layout.leftMargin: 8
                    Layout.rightMargin: 8
                    spacing: 6

                    MIcon { Layout.alignment: Qt.AlignVCenter; Layout.preferredWidth: 16; Layout.preferredHeight: 16; name: "duplicates"; size: 16; color: Theme.accentText }
                    MText {
                        Layout.fillWidth: true
                        Layout.alignment: Qt.AlignVCenter
                        text: "重复与相似图清理"
                        color: Theme.textPrimary
                        fontSize: Theme.fontSizeSm
                        fontWeight: Theme.weightDemibold
                    }
                }

                MText {
                    Layout.fillWidth: true
                    Layout.leftMargin: 8
                    Layout.rightMargin: 8
                    text: "基于 BLAKE3 文件指纹与 pHash 视觉感知哈希，自动识别完全重复和近似构图，一键保留高分辨率原图。"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightLight
                    wrap: true
                }

                MButton {
                    Layout.fillWidth: true
                    Layout.leftMargin: 6
                    Layout.rightMargin: 6
                    text: "打开去重扫描工作室"
                    compact: true
                    variant: "primary"
                    onClicked: sidebarRoot.openDuplicateStudio()
                }

                Item { Layout.fillHeight: true }
            }

            // 模式：回收站
            ColumnLayout {
                visible: sidebarRoot.activeRailTab === "trash"
                Layout.fillWidth: true
                Layout.fillHeight: true
                spacing: 10

                RowLayout {
                    Layout.fillWidth: true
                    Layout.leftMargin: 8
                    Layout.rightMargin: 8
                    spacing: 6

                    MIcon { Layout.alignment: Qt.AlignVCenter; Layout.preferredWidth: 16; Layout.preferredHeight: 16; name: "trash"; size: 16; color: Theme.accentText }
                    MText {
                        Layout.fillWidth: true
                        Layout.alignment: Qt.AlignVCenter
                        text: "回收站"
                        color: Theme.textPrimary
                        fontSize: Theme.fontSizeSm
                        fontWeight: Theme.weightDemibold
                    }
                    Text {
                        Layout.alignment: Qt.AlignVCenter
                        verticalAlignment: Text.AlignVCenter
                        text: String(LibraryController.countTrashed)
                        color: Theme.accentText
                        font.family: Theme.fontMono
                        font.pixelSize: 12
                        font.weight: Font.DemiBold
                    }
                }

                MText {
                    Layout.fillWidth: true
                    Layout.leftMargin: 8
                    Layout.rightMargin: 8
                    text: "移入回收站的素材可右键恢复至素材库，或选中后按 Delete 彻底删除释放磁盘空间。"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightLight
                    wrap: true
                }

                Item { Layout.fillHeight: true }
            }
        }
    }

    // 侧边抽屉拖拽宽度手柄（168~360px）
    MouseArea {
        id: resizer
        visible: !AppShellController.sidebarCollapsed
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        anchors.right: parent.right
        width: 5
        cursorShape: Qt.SizeHorCursor
        hoverEnabled: true

        property real startGlobalX: 0
        property real startWidth: Theme.drawerWidth

        Rectangle {
            anchors.top: parent.top
            anchors.bottom: parent.bottom
            anchors.right: parent.right
            width: 2
            color: (resizer.pressed || resizer.containsMouse) ? Theme.accent : "transparent"
            opacity: 0.8
        }

        onPressed: (mouse) => {
            sidebarRoot.dragging = true
            startGlobalX = mapToGlobal(mouse.x, mouse.y).x
            startWidth = AppShellController.sidebarWidth
        }

        onPositionChanged: (mouse) => {
            if (!pressed) return
            const curX = mapToGlobal(mouse.x, mouse.y).x
            AppShellController.sidebarWidth = startWidth + (curX - startGlobalX)
        }

        onReleased: {
            sidebarRoot.dragging = false
            AppShellController.saveState()
        }

        onCanceled: {
            sidebarRoot.dragging = false
            AppShellController.saveState()
        }
    }
}
