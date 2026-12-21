// MSettingsRow.qml — Atelier 极简设置行（标题优先 + 可选极简说明 + 右侧控制槽）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Rectangle {
    id: rowRoot

    property string title: ""
    property string description: ""
    property color titleColor: Theme.textPrimary
    property bool titleBold: true
    property int controlSpacing: 10
    property bool showDivider: true
    property bool surfaceCard: false
    property bool showFooterDivider: false
    property color cardColor: Theme.bgSurfaceSubtle
    property color cardBorderColor: Theme.borderSubtle

    default property alias controls: controlRow.data
    property alias footer: footerCol.data

    Layout.fillWidth: true
    Layout.minimumWidth: 0
    implicitHeight: cardCol.implicitHeight + (rowRoot.surfaceCard ? 28 : 28)
    radius: rowRoot.surfaceCard ? Theme.radiusCard : 0
    antialiasing: rowRoot.surfaceCard
    color: rowRoot.surfaceCard ? rowRoot.cardColor : "transparent"
    border.width: 0
    Behavior on color { ColorAnimation { duration: Theme.animNormal } }

    ColumnLayout {
        id: cardCol
        anchors {
            left: parent.left
            right: parent.right
            top: parent.top
            leftMargin: rowRoot.surfaceCard ? 16 : 4
            rightMargin: rowRoot.surfaceCard ? 16 : 4
            topMargin: 14
        }
        spacing: 12

        RowLayout {
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            spacing: rowRoot.controlSpacing

            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                Layout.rightMargin: 16
                spacing: 3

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
                    wrap: true
                    maxLines: 3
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
            spacing: 10
        }
    }

    Rectangle {
        visible: !rowRoot.surfaceCard && rowRoot.showDivider
        anchors { left: parent.left; right: parent.right; bottom: parent.bottom; leftMargin: 4; rightMargin: 4 }
        height: 1
        color: Theme.borderSubtle
    }
}
