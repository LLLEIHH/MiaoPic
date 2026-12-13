pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

/// 极简顶部素材库区块（○ 素材库名   ⇄），点击右侧切换图标或卡片进入素材库管理窗口。
Rectangle {
    id: switcherRoot

    signal openLibraryManager()

    Layout.fillWidth: true
    implicitHeight: 38
    radius: Theme.radiusSm
    color: cardMouse.pressed ? Theme.bgPressed : (cardMouse.containsMouse ? Theme.bgCardHover : Theme.bgCard)
    border.width: 1
    border.color: cardMouse.containsMouse ? Theme.borderStrong : Theme.borderCard
    scale: cardMouse.pressed ? 0.985 : 1.0

    Behavior on color { ColorAnimation { duration: Theme.animMicro } }
    Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }
    Behavior on scale { NumberAnimation { duration: 95; easing.type: Easing.OutCubic } }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: 10
        anchors.rightMargin: 8
        spacing: 8

        // 空心状态圆环（○）
        Rectangle {
            Layout.alignment: Qt.AlignVCenter
            implicitWidth: 11
            implicitHeight: 11
            radius: 6
            color: "transparent"
            border.width: 1.6
            border.color: {
                if (!LibraryController.libraryOpen) return Theme.textMuted
                if (LibraryController.offlineRootCount > 0) return Theme.statusBusy
                if (LibraryController.readOnly) return Theme.accent
                return Theme.textPrimary
            }
        }

        // 素材库名（L2 局部强调）
        MText {
            Layout.fillWidth: true
            Layout.alignment: Qt.AlignVCenter
            text: LibraryController.libraryName
            color: Theme.textPrimary
            fontSize: Theme.fontSizeMd
            fontWeight: Theme.weightEmphasis
            elideRight: true
        }

        // 右侧切换管理图标（⇄ 点击进入素材库管理窗口）
        Rectangle {
            id: switchBtn
            objectName: "openLibraryManagerBtn"
            Layout.alignment: Qt.AlignVCenter
            implicitWidth: 26
            implicitHeight: 26
            radius: Theme.radiusXs
            color: switchMouse.pressed ? Theme.accentRing : (switchMouse.containsMouse ? Theme.accentSoft : "transparent")
            scale: switchMouse.pressed ? 0.92 : 1.0
            Behavior on color { ColorAnimation { duration: Theme.animMicro } }
            Behavior on scale { NumberAnimation { duration: 95; easing.type: Easing.OutCubic } }

            MIcon {
                anchors.centerIn: parent
                name: "swap"
                size: 16
                color: switchMouse.containsMouse ? Theme.accentText : Theme.textSecondary
            }

            MouseArea {
                id: switchMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: switcherRoot.openLibraryManager()
            }

            MTooltip {
                visible: switchMouse.containsMouse
                text: "打开素材库管理窗口"
            }
        }
    }

    MouseArea {
        id: cardMouse
        anchors.fill: parent
        anchors.rightMargin: 34
        hoverEnabled: true
        cursorShape: Qt.PointingHandCursor
        onClicked: switcherRoot.openLibraryManager()
    }
}
