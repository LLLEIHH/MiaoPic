// MSettingsRow.qml — Monolith Glass 通用设置卡片行（标题 + 说明 + 右侧控制槽 + 可选底部扩展槽）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Rectangle {
    id: rowRoot

    property string title: ""
    property string description: ""
    property color titleColor: Theme.textBody
    property bool titleBold: false
    property int controlSpacing: 8
    property bool showFooterDivider: false
    property color cardColor: Theme.bgSurfaceSubtle
    property color cardBorderColor: Theme.borderSubtle

    default property alias controls: controlRow.data
    property alias footer: footerCol.data

    Layout.fillWidth: true
    Layout.minimumWidth: 0
    implicitHeight: cardCol.implicitHeight + 22
    radius: Theme.radiusCard
    antialiasing: true
    color: rowRoot.cardColor
    border.width: 1
    border.color: rowRoot.cardBorderColor
    Behavior on color { ColorAnimation { duration: Theme.animNormal } }
    Behavior on border.color { ColorAnimation { duration: Theme.animNormal } }

    ColumnLayout {
        id: cardCol
        anchors { left: parent.left; right: parent.right; top: parent.top; leftMargin: 14; rightMargin: 14; topMargin: 11 }
        spacing: 8

        RowLayout {
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            spacing: rowRoot.controlSpacing

            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 2

                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: rowRoot.title
                    color: rowRoot.titleColor
                    fontSize: Theme.fontSizeMd
                    fontWeight: rowRoot.titleBold ? Theme.weightEmphasis : Theme.weightRegular
                    elideRight: true
                }

                MText {
                    visible: rowRoot.description.length > 0
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: rowRoot.description
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            RowLayout {
                id: controlRow
                spacing: rowRoot.controlSpacing
            }
        }

        Rectangle {
            visible: rowRoot.showFooterDivider && footerCol.visible
            Layout.fillWidth: true
            implicitHeight: 1
            color: Theme.borderSubtle
        }

        ColumnLayout {
            id: footerCol
            visible: children.length > 0
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            spacing: 6
        }
    }
}
