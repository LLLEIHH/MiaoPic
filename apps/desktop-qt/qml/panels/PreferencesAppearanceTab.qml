// PreferencesAppearanceTab.qml — 偏好设置：外观与界面标签页
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: appearanceTab
    spacing: 8

    // 1. 主题模式
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: themeRow.implicitHeight + 18
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: themeRow
            anchors.fill: parent
            anchors.leftMargin: 12
            anchors.rightMargin: 12
            spacing: 10

            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 2

                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "界面主题 (" + ShortcutRegistry.seqToggleTheme + ")"
                    color: Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightRegular
                    elideRight: true
                }
                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "亮室浅色与暗房深色双中性灰画布，切换零布局抖动"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            Repeater {
                model: [
                    { id: "light", label: "亮室浅色" },
                    { id: "dark", label: "暗房深色" },
                    { id: "system", label: "跟随系统" }
                ]
                delegate: MButton {
                    id: themeBtn
                    required property var modelData
                    text: String(themeBtn.modelData.label)
                    compact: true
                    active: Theme.themeMode === String(themeBtn.modelData.id)
                    onClicked: Theme.setThemeMode(String(themeBtn.modelData.id))
                }
            }
        }
    }

    // 2. 主题强调色（带真实色点预览）
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: accentRow.implicitHeight + 18
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: accentRow
            anchors.fill: parent
            anchors.leftMargin: 12
            anchors.rightMargin: 12
            spacing: 10

            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 2

                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "主题强调色"
                    color: Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightRegular
                    elideRight: true
                }
                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "用于当前选中态、主操作按钮与星标高亮"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            Repeater {
                model: [
                    { id: "orange", label: "焦橙", swatch: "#FF5A1F" },
                    { id: "cobalt", label: "冰川蓝", swatch: "#3B82F6" },
                    { id: "emerald", label: "翡翠绿", swatch: "#10B981" },
                    { id: "mono", label: "黑白", swatch: Theme.isDark ? "#E4E4EA" : "#24242B" }
                ]
                delegate: Rectangle {
                    id: accChip
                    required property var modelData
                    readonly property bool isAct: AppShellController.accentPreset === String(accChip.modelData.id)

                    implicitWidth: accInner.implicitWidth + 16
                    implicitHeight: Theme.controlHeightSm
                    radius: Theme.radiusSm
                    color: accChip.isAct
                        ? Theme.accentSoft
                        : (accMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
                    border.width: 1
                    border.color: accChip.isAct
                        ? Theme.accentRing
                        : (accMouse.containsMouse ? Theme.borderStrong : Theme.borderSubtle)

                    RowLayout {
                        id: accInner
                        anchors.centerIn: parent
                        spacing: 5

                        Rectangle {
                            implicitWidth: 8
                            implicitHeight: 8
                            radius: 4
                            color: String(accChip.modelData.swatch)
                        }
                        MText {
                            text: String(accChip.modelData.label)
                            color: accChip.isAct
                                ? Theme.accentText
                                : (accMouse.containsMouse ? Theme.textPrimary : Theme.textBody)
                            fontSize: Theme.fontSizeXs
                            fontWeight: accChip.isAct ? Theme.weightEmphasis : Theme.weightRegular
                        }
                    }

                    MouseArea {
                        id: accMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: AppShellController.accentPreset = String(accChip.modelData.id)
                    }
                }
            }
        }
    }

    // 3. 左侧抽屉宽度
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: drawerRow.implicitHeight + 18
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: drawerRow
            anchors.fill: parent
            anchors.leftMargin: 12
            anchors.rightMargin: 12
            spacing: 10

            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 2

                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "左侧抽屉宽度（当前 " + Math.round(AppShellController.sidebarWidth) + "px）"
                    color: Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightRegular
                    elideRight: true
                }
                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "也可直接拖动侧栏右缘自由调整（168~360px）"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            Repeater {
                model: [184, 220, 260, 320]
                delegate: MButton {
                    id: widthBtn
                    required property int modelData
                    text: widthBtn.modelData + "px"
                    compact: true
                    active: Math.round(AppShellController.sidebarWidth) === widthBtn.modelData
                    onClicked: {
                        AppShellController.sidebarCollapsed = false
                        AppShellController.sidebarWidth = widthBtn.modelData
                        AppShellController.saveState()
                    }
                }
            }
        }
    }

    // 4. 属性检查器形态
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: inspModeRow.implicitHeight + 18
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: inspModeRow
            anchors.fill: parent
            anchors.leftMargin: 12
            anchors.rightMargin: 12
            spacing: 10

            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 2

                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "属性检查器样式 (" + ShortcutRegistry.seqToggleInspector + ")"
                    color: Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightRegular
                    elideRight: true
                }
                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "选择默认悬浮圆角玻璃 HUD 或右侧贴边实底固定栏"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            MButton {
                text: "悬浮玻璃"
                compact: true
                active: !AppShellController.inspectorPinned
                onClicked: AppShellController.inspectorPinned = false
            }
            MButton {
                text: "贴边固定"
                compact: true
                active: AppShellController.inspectorPinned
                onClicked: AppShellController.inspectorPinned = true
            }
        }
    }
}
