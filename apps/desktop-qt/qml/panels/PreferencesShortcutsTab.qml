// PreferencesShortcutsTab.qml — 偏好设置：全局键盘快捷键速查表（直读 ShortcutRegistry 单一真相源）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: shortcutsTab
    spacing: 6

    Repeater {
        model: ShortcutRegistry.helpEntries
        delegate: Rectangle {
            id: shortcutRowCard
            required property var modelData
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            implicitHeight: 30
            radius: Theme.radiusXs
            color: Theme.bgInput

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 8
                anchors.rightMargin: 10
                spacing: 10

                MPill {
                    Layout.preferredWidth: 132
                    label: String(shortcutRowCard.modelData.key)
                    active: false
                }
                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: String(shortcutRowCard.modelData.desc)
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }
        }
    }
}
