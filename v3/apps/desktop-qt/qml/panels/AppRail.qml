// AppRail.qml — Monolith Glass 左侧 52px 极窄功能导轨
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Rectangle {
    id: railRoot

    property string activeRailTab: "all"

    signal selectRailTab(string tabId)
    signal openSyncModal()
    signal openPluginModal()
    signal openShortcutsModal()
    signal openDuplicateStudio()
    signal openInsightsModal()
    signal resetAllFilters()

    implicitWidth: Theme.railWidth
    color: Theme.bgRail

    Behavior on color { ColorAnimation { duration: Theme.animNormal } }

    // 右侧 1px 结构边线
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
        anchors.bottomMargin: 10
        spacing: 6

        // 顶部无底框放大品牌图标（点击一键复位全部筛选并回到全部素材）
        Item {
            Layout.alignment: Qt.AlignHCenter
            implicitWidth: 40
            implicitHeight: 40

            Image {
                anchors.centerIn: parent
                width: 36
                height: 36
                source: "qrc:/qt/qml/MiaoPic/icons/app-icon-128.png"
                sourceSize: Qt.size(128, 128)
                fillMode: Image.PreserveAspectFit
                smooth: true
                mipmap: true
                scale: brandMouse.containsMouse ? 1.06 : 1.0

                Behavior on scale { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
            }

            MouseArea {
                id: brandMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: railRoot.resetAllFilters()
            }

            MTooltip {
                visible: brandMouse.containsMouse
                text: "MiaoPic · 点击复位全部筛选"
            }
        }

        Item { implicitHeight: 2 }

        // 核心导航按钮组（严格按草稿图顺序：全部素材 / 分类文件夹 / 标签 / 星标筛选 / 自由画板 / 未分类素材 / 重复与相似图清理 / 回收站）
        Repeater {
            model: [
                { id: "all", icon: "all", tip: "全部素材" },
                { id: "folders", icon: "folder", tip: "分类文件夹" },
                { id: "tags", icon: "tag", tip: "标签" },
                { id: "stars", icon: "star", tip: "星标筛选" },
                { id: "board", icon: "board", tip: "自由画板" },
                { id: "orphans", icon: "orphans", tip: "未分类素材" },
                { id: "duplicates", icon: "duplicates", tip: "重复与相似图清理" },
                { id: "trash", icon: "trash", tip: "回收站" }
            ]
            delegate: Item {
                id: railBtn
                required property var modelData
                readonly property string itemId: String(railBtn.modelData.id)
                readonly property bool isActive: railRoot.activeRailTab === itemId

                Layout.fillWidth: true
                implicitHeight: 36

                // 左侧 3px 垂直焦橙指示条
                Rectangle {
                    visible: railBtn.isActive
                    anchors.left: parent.left
                    anchors.verticalCenter: parent.verticalCenter
                    width: 3
                    height: 20
                    radius: 2
                    color: Theme.accent
                }

                Rectangle {
                    objectName: "railBtn_" + railBtn.itemId
                    anchors.centerIn: parent
                    width: 36
                    height: 34
                    radius: Theme.radiusSm
                    color: railBtn.isActive
                        ? Theme.accentSoft
                        : (btnMouse.containsMouse ? Theme.bgHover : "transparent")
                    border.width: railBtn.isActive ? 1 : 0
                    border.color: Theme.accentRing

                    Behavior on color { ColorAnimation { duration: Theme.animFast } }

                    MIcon {
                        anchors.centerIn: parent
                        name: String(railBtn.modelData.icon)
                        size: 16
                        color: railBtn.isActive
                            ? Theme.accentText
                            : (btnMouse.containsMouse ? Theme.textPrimary : Theme.textSecondary)
                    }

                    MouseArea {
                        id: btnMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: {
                            railRoot.selectRailTab(railBtn.itemId)
                            if (railBtn.itemId === "duplicates") {
                                railRoot.openDuplicateStudio()
                                return
                            }
                            if (railBtn.itemId === "board") {
                                AppShellController.activePage = "board"
                                if (!BoardController.boardOpen && LibraryController.boards.length > 0) {
                                    BoardController.openBoard(String(LibraryController.boards[0].id))
                                }
                                return
                            }
                            AppShellController.activePage = "gallery"
                            if (railBtn.itemId === "all") {
                                LibraryController.setMinRating(0)
                                LibraryController.selectSection("all")
                            } else if (railBtn.itemId === "folders") {
                                if (LibraryController.activeSection !== "folder" && LibraryController.activeSection !== "all") {
                                    LibraryController.selectSection("all")
                                }
                            } else if (railBtn.itemId === "tags") {
                                if (LibraryController.activeSection === "trash" || LibraryController.activeSection === "orphans") {
                                    LibraryController.selectSection("all")
                                }
                            } else if (railBtn.itemId === "stars") {
                                LibraryController.selectSection("all")
                                if (LibraryController.minRating === 0) {
                                    LibraryController.setMinRating(5)
                                }
                            } else if (railBtn.itemId === "orphans") {
                                LibraryController.setMinRating(0)
                                LibraryController.selectSection("orphans")
                            } else if (railBtn.itemId === "trash") {
                                LibraryController.setMinRating(0)
                                LibraryController.selectSection("trash")
                            }
                        }
                    }

                    MTooltip {
                        visible: btnMouse.containsMouse
                        text: String(railBtn.modelData.tip)
                    }
                }
            }
        }

        Item { Layout.fillHeight: true }

        // 底部实用工具分隔线
        Rectangle {
            Layout.alignment: Qt.AlignHCenter
            implicitWidth: 24
            implicitHeight: 1
            color: Theme.borderSubtle
        }

        // 抽屉折叠开关 (B / [)
        Item {
            Layout.alignment: Qt.AlignHCenter
            implicitWidth: 36
            implicitHeight: 32

            Rectangle {
                anchors.fill: parent
                radius: Theme.radiusSm
                color: !AppShellController.sidebarCollapsed
                    ? Theme.accentSoft
                    : (drawerToggleMouse.containsMouse ? Theme.bgHover : "transparent")

                MIcon {
                    anchors.centerIn: parent
                    name: "sidebar"
                    size: 16
                    color: !AppShellController.sidebarCollapsed
                        ? Theme.accentText
                        : (drawerToggleMouse.containsMouse ? Theme.textPrimary : Theme.textSecondary)
                }

                MouseArea {
                    id: drawerToggleMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: AppShellController.toggleSidebar()
                }
                MTooltip {
                    visible: drawerToggleMouse.containsMouse
                    text: AppShellController.sidebarCollapsed ? "展开左侧抽屉 (B)" : "折叠左侧抽屉 (B)"
                }
            }
        }

        // 双主题一键切换 (T)
        Item {
            Layout.alignment: Qt.AlignHCenter
            implicitWidth: 36
            implicitHeight: 32

            Rectangle {
                anchors.fill: parent
                radius: Theme.radiusSm
                color: themeMouse.containsMouse ? Theme.bgHover : "transparent"

                MIcon {
                    anchors.centerIn: parent
                    name: Theme.isDark ? "sun" : "moon"
                    size: 16
                    color: themeMouse.containsMouse ? Theme.accentText : Theme.textSecondary
                }

                MouseArea {
                    id: themeMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: Theme.toggleTheme()
                }
                MTooltip {
                    visible: themeMouse.containsMouse
                    text: Theme.isDark ? "切换亮室浅色 (T)" : "切换暗房深色 (T)"
                }
            }
        }

        // 同步与多库
        Item {
            Layout.alignment: Qt.AlignHCenter
            implicitWidth: 36
            implicitHeight: 32

            Rectangle {
                anchors.fill: parent
                radius: Theme.radiusSm
                color: (SyncController.isManagedLibrary && SyncController.remotePath.length > 0)
                    ? Theme.accentSoft
                    : (syncBtnMouse.containsMouse ? Theme.bgHover : "transparent")

                MIcon {
                    anchors.centerIn: parent
                    name: "sync"
                    size: 16
                    color: SyncController.syncing
                        ? Theme.accentText
                        : (syncBtnMouse.containsMouse ? Theme.textPrimary : Theme.textSecondary)
                }

                MouseArea {
                    id: syncBtnMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: railRoot.openSyncModal()
                }
                MTooltip {
                    visible: syncBtnMouse.containsMouse
                    text: "增量同步配置"
                }
            }
        }

        // Sidecar 插件
        Item {
            Layout.alignment: Qt.AlignHCenter
            implicitWidth: 36
            implicitHeight: 32

            Rectangle {
                anchors.fill: parent
                radius: Theme.radiusSm
                color: pluginBtnMouse.containsMouse ? Theme.bgHover : "transparent"

                MIcon {
                    anchors.centerIn: parent
                    name: "plugins"
                    size: 16
                    color: pluginBtnMouse.containsMouse ? Theme.textPrimary : Theme.textSecondary
                }

                MouseArea {
                    id: pluginBtnMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: railRoot.openPluginModal()
                }
                MTooltip {
                    visible: pluginBtnMouse.containsMouse
                    text: "插件管理与全格式增强"
                }
            }
        }

        // 设置与快捷键面板
        Item {
            Layout.alignment: Qt.AlignHCenter
            implicitWidth: 36
            implicitHeight: 32

            Rectangle {
                anchors.fill: parent
                radius: Theme.radiusSm
                color: settingsMouse.containsMouse ? Theme.bgHover : "transparent"

                MIcon {
                    anchors.centerIn: parent
                    name: "settings"
                    size: 16
                    color: settingsMouse.containsMouse ? Theme.textPrimary : Theme.textSecondary
                }

                MouseArea {
                    id: settingsMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: railRoot.openShortcutsModal()
                }
                MTooltip {
                    visible: settingsMouse.containsMouse
                    text: "外观设置、抽屉宽度与快捷键"
                }
            }
        }
    }
}
