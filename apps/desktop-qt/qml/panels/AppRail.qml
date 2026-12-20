// AppRail.qml — Monolith Glass 左侧 52px 极窄功能导轨
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Rectangle {
    id: railRoot

    property string activeRailTab: "all"
    readonly property var navItems: [
        { id: "all", icon: "all", tip: "全部素材" }, { id: "folders", icon: "folder", tip: "文件夹" },
        { id: "tags", icon: "tag", tip: "标签" }, { id: "stars", icon: "star", tip: "星标" },
        { id: "board", icon: "board", tip: "白板" }, { id: "orphans", icon: "orphans", tip: "未分类" },
        { id: "duplicates", icon: "duplicates", tip: "去重清理" }, { id: "trash", icon: "trash", tip: "回收站" }
    ]
    readonly property int activeNavIndex: {
        for (let i = 0; i < railRoot.navItems.length; ++i) {
            if (String(railRoot.navItems[i].id) === railRoot.activeRailTab) return i
        }
        return -1
    }
    property int hoveredNavIdx: -1
    property int pillNavIdx: 0
    property bool pillAnimateY: false

    function enterNavRow(idx: int): void {
        navLeaveTimer.stop()
        railRoot.pillAnimateY = (railRoot.hoveredNavIdx >= 0 && railRoot.hoveredNavIdx !== idx)
        railRoot.pillNavIdx = idx
        railRoot.hoveredNavIdx = idx
    }
    function exitNavRow(idx: int): void {
        if (railRoot.hoveredNavIdx === idx) navLeaveTimer.restart()
    }

    Timer {
        id: navLeaveTimer
        interval: 45
        repeat: false
        onTriggered: railRoot.hoveredNavIdx = -1
    }

    signal selectRailTab(string tabId)
    signal openSyncModal()
    signal openPluginModal()
    signal openPreferencesModal()
    signal openDuplicateStudio()
    signal resetAllFilters()

    function activateNavTab(itemId: string): void {
        railRoot.selectRailTab(itemId)
        if (itemId === "duplicates") { railRoot.openDuplicateStudio(); return }
        if (itemId === "board") {
            if (AppShellController.boardDetached) {
                AppShellController.raiseBoardWindow()
                return
            }
            AppShellController.activePage = "board"
            if (!BoardController.boardOpen && LibraryController.boards.length > 0) BoardController.openBoard(String(LibraryController.boards[0].id))
            return
        }
        AppShellController.activePage = "gallery"
        if (itemId === "all" || itemId === "orphans" || itemId === "trash") {
            LibraryController.setMinRating(0)
            LibraryController.selectSection(itemId)
        } else if (itemId === "folders") {
            if (LibraryController.activeSection !== "folder" && LibraryController.activeSection !== "all") LibraryController.selectSection("all")
        } else if (itemId === "tags") {
            if (LibraryController.activeSection === "trash" || LibraryController.activeSection === "orphans") LibraryController.selectSection("all")
        } else if (itemId === "stars") {
            LibraryController.selectSection("all")
            if (LibraryController.minRating === 0) LibraryController.setMinRating(5)
        }
    }

    component RailToolBtn: Item {
        id: toolBtn
        property string iconName: ""
        property string tip: ""
        property bool activeBg: false
        property bool activeIcon: false
        property bool hoverAccent: false
        signal triggered()

        Layout.alignment: Qt.AlignHCenter
        implicitWidth: 36; implicitHeight: 32

        Rectangle {
            anchors.fill: parent; radius: Theme.radiusSm
            color: toolBtn.activeBg ? Theme.accentSoft : (toolMouse.pressed ? Theme.bgPressed : (toolMouse.containsMouse ? Theme.bgHover : "transparent"))
            border.width: toolBtn.activeBg ? 1 : 0
            border.color: Theme.accentRing
            scale: toolMouse.pressed ? 0.93 : 1.0
            Behavior on color { ColorAnimation { duration: Theme.animMicro } }
            Behavior on scale { NumberAnimation { duration: 95; easing.type: Easing.OutCubic } }

            MIcon {
                anchors.centerIn: parent; name: toolBtn.iconName; size: 16
                color: toolBtn.activeIcon ? Theme.accentText
                    : (toolMouse.containsMouse ? (toolBtn.hoverAccent ? Theme.accentText : Theme.textPrimary) : Theme.textSecondary)
            }
            MouseArea { id: toolMouse; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: toolBtn.triggered() }
            MTooltip { visible: toolMouse.containsMouse; text: toolBtn.tip }
        }
    }

    implicitWidth: Theme.railWidth
    color: Theme.bgRail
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
        anchors { fill: parent; topMargin: 10; bottomMargin: 10 }
        spacing: 6

        // 顶部无底框品牌图标
        Item {
            Layout.alignment: Qt.AlignHCenter; implicitWidth: 40; implicitHeight: 40
            Image {
                anchors.centerIn: parent; width: 36; height: 36
                source: "qrc:/qt/qml/MiaoPic/icons/app-icon-128.png"
                sourceSize: Qt.size(128, 128); fillMode: Image.PreserveAspectFit; smooth: true; mipmap: true
                scale: brandMouse.containsMouse ? 1.06 : 1.0
                Behavior on scale { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
            }
            MouseArea { id: brandMouse; anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor; onClicked: railRoot.resetAllFilters() }
            MTooltip { visible: brandMouse.containsMouse; text: "重置全部筛选" }
        }

        Item { implicitHeight: 2 }

        // 核心导航按钮组（共享滑动悬浮胶囊 + 滑动左侧活跃指示条）
        Item {
            Layout.fillWidth: true
            implicitHeight: navCol.implicitHeight

            // 滑动左侧 3px 活跃指示条
            Rectangle {
                visible: railRoot.activeNavIndex >= 0
                anchors.left: parent.left
                width: 3
                height: 20
                radius: 1.5
                y: Math.max(0, railRoot.activeNavIndex) * (36 + 6) + 8
                color: Theme.accent
                Behavior on y { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
                Behavior on color { ColorAnimation { duration: Theme.animNormal } }
            }

            // 滑动悬浮胶囊（非当前激活项平滑跟随，消除跨项间隙闪烁）
            Rectangle {
                anchors.horizontalCenter: parent.horizontalCenter
                width: 36
                height: 34
                radius: Theme.radiusSm
                y: railRoot.pillNavIdx * (36 + 6) + 1
                opacity: (railRoot.hoveredNavIdx >= 0 && railRoot.hoveredNavIdx !== railRoot.activeNavIndex) ? 1.0 : 0.0
                color: Theme.bgHover
                border.width: 1
                border.color: Theme.borderSubtle
                Behavior on y {
                    enabled: railRoot.pillAnimateY
                    NumberAnimation { duration: 115; easing.type: Easing.OutCubic }
                }
                Behavior on opacity { NumberAnimation { duration: Theme.animMicro; easing.type: Easing.OutQuad } }
            }

            ColumnLayout {
                id: navCol
                anchors { left: parent.left; right: parent.right; top: parent.top }
                spacing: 6

                Repeater {
                    model: railRoot.navItems
                    delegate: Item {
                        id: railBtn
                        required property var modelData
                        required property int index
                        readonly property string itemId: String(railBtn.modelData.id)
                        readonly property bool isActive: railRoot.activeRailTab === itemId

                        Layout.fillWidth: true; implicitHeight: 36

                        Rectangle {
                            objectName: "railBtn_" + railBtn.itemId
                            anchors.centerIn: parent; width: 36; height: 34; radius: Theme.radiusSm
                            color: railBtn.isActive ? Theme.accentSoft : (btnMouse.pressed ? Theme.bgPressed : "transparent")
                            border.width: railBtn.isActive ? 1 : 0; border.color: Theme.accentRing
                            scale: btnMouse.pressed ? 0.93 : 1.0
                            Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                            Behavior on scale { NumberAnimation { duration: 95; easing.type: Easing.OutCubic } }

                            MIcon {
                                anchors.centerIn: parent; name: String(railBtn.modelData.icon); size: 16
                                color: railBtn.isActive ? Theme.accentText : (btnMouse.containsMouse ? Theme.textPrimary : Theme.textSecondary)
                            }
                            MouseArea {
                                id: btnMouse
                                anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
                                onEntered: railRoot.enterNavRow(railBtn.index)
                                onExited: railRoot.exitNavRow(railBtn.index)
                                onClicked: railRoot.activateNavTab(railBtn.itemId)
                            }
                            MTooltip { visible: btnMouse.containsMouse; text: String(railBtn.modelData.tip) }
                        }
                    }
                }
            }
        }

        Item { Layout.fillHeight: true }
        Rectangle { Layout.alignment: Qt.AlignHCenter; implicitWidth: 24; implicitHeight: 1; color: Theme.borderSubtle }

        RailToolBtn { iconName: "sidebar"; activeBg: !AppShellController.sidebarCollapsed; activeIcon: !AppShellController.sidebarCollapsed; tip: AppShellController.sidebarCollapsed ? "展开侧边栏 (B)" : "收起侧边栏 (B)"; onTriggered: AppShellController.toggleSidebar() }
        RailToolBtn { iconName: Theme.isDark ? "sun" : "moon"; hoverAccent: true; tip: Theme.isDark ? "切换浅色主题 (T)" : "切换深色主题 (T)"; onTriggered: Theme.toggleTheme() }
        RailToolBtn { iconName: "sync"; activeBg: SyncController.syncSupported && SyncController.remotePath.length > 0; activeIcon: SyncController.syncing; tip: "多设备同步"; onTriggered: railRoot.openSyncModal() }
        RailToolBtn { iconName: "plugins"; tip: "插件管理"; onTriggered: railRoot.openPluginModal() }
        RailToolBtn { iconName: "settings"; tip: "偏好设置"; onTriggered: railRoot.openPreferencesModal() }
    }
}
