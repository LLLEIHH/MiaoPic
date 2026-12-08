// PreferencesModal.qml — Monolith Glass 分类偏好设置中心（按 Tab Loader 懒加载）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

MModal {
    id: prefModal

    property string activeTab: "appearance"

    title: "偏好设置"
    dialogWidth: 672

    function tabUrlFor(tabId: string): string {
        switch (tabId) {
        case "browse":
            return "PreferencesBrowseTab.qml"
        case "performance":
            return "PreferencesPerformanceTab.qml"
        case "workflow":
            return "PreferencesWorkflowTab.qml"
        case "shortcuts":
            return "PreferencesShortcutsTab.qml"
        case "appearance":
        default:
            return "PreferencesAppearanceTab.qml"
        }
    }

    onActiveTabChanged: settingsFlick.contentY = 0

    // 顶部分段标签导航条
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: 36
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            anchors.fill: parent
            anchors.margins: 3
            spacing: 4

            Repeater {
                model: [
                    { id: "appearance", label: "外观与界面" },
                    { id: "browse", label: "画廊与灯箱" },
                    { id: "performance", label: "性能设置" },
                    { id: "workflow", label: "导入与编辑器" },
                    { id: "shortcuts", label: "快捷键" }
                ]
                delegate: Rectangle {
                    id: tabItem
                    required property var modelData
                    readonly property bool isCurrent: prefModal.activeTab === String(tabItem.modelData.id)

                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    Layout.minimumWidth: 0
                    radius: Theme.radiusXs
                    color: tabItem.isCurrent
                        ? Theme.accentSoft
                        : (tabMouse.containsMouse ? Theme.bgHover : "transparent")
                    border.width: tabItem.isCurrent ? 1 : 0
                    border.color: Theme.accentRing

                    Behavior on color { ColorAnimation { duration: Theme.animFast } }

                    MText {
                        anchors.centerIn: parent
                        width: Math.min(implicitWidth, Math.max(0, parent.width - 8))
                        text: String(tabItem.modelData.label)
                        color: tabItem.isCurrent
                            ? Theme.accentText
                            : (tabMouse.containsMouse ? Theme.textPrimary : Theme.textSecondary)
                        fontSize: Theme.fontSizeXs
                        fontWeight: tabItem.isCurrent ? Theme.weightEmphasis : Theme.weightRegular
                        horizontalAlignment: Qt.AlignHCenter
                        elideRight: true
                    }

                    MouseArea {
                        id: tabMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: prefModal.activeTab = String(tabItem.modelData.id)
                    }
                }
            }
        }
    }

    // 固定高度内容视口：通过 Loader 按当前激活 Tab 懒加载，仅实例化 1 页内容
    Flickable {
        id: settingsFlick
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: 376
        contentWidth: width
        contentHeight: (tabLoader.item ? tabLoader.item.implicitHeight : 0) + 4
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        ScrollBar.vertical: MScrollBar { id: settingsVBar }

        Loader {
            id: tabLoader
            objectName: "preferencesTabLoader"
            width: settingsFlick.width - (settingsVBar.visible ? 10 : 0)
            active: prefModal.visible
            source: prefModal.tabUrlFor(prefModal.activeTab)
        }
    }

    Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

    // 底栏：引擎信息 + 恢复默认 + 完成
    RowLayout {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        Layout.topMargin: 2
        spacing: 8

        MText {
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            text: AppShellController.textEngineSummary + " · FFI v" + EngineController.ffiVersion
            color: Theme.textMuted
            fontSize: Theme.fontSizeXs
            fontWeight: Theme.weightRegular
            elideRight: true
        }

        MButton {
            text: "恢复默认"
            variant: "ghost"
            compact: true
            onClicked: AppShellController.resetUiDefaults()
        }

        MButton {
            text: "完成"
            variant: "primary"
            compact: true
            onClicked: prefModal.closed()
        }
    }
}
