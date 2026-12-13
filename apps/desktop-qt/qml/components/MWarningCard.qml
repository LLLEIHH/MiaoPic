// MWarningCard.qml — 通用高亮告警/说明信息框（支持标题、正文、分点列表与受影响文件预览）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Rectangle {
    id: cardRoot

    property string heading: ""
    property color headingColor: Theme.statusError
    property string bodyText: ""
    property color bodyColor: Theme.textPrimary
    property var bullets: []
    property string previewHeader: ""
    property var previewLines: []
    property color cardColor: Theme.dangerSoft
    property color cardBorderColor: Theme.dangerRing
    property int cardPadding: 12
    property int contentSpacing: 6

    Layout.fillWidth: true
    Layout.minimumWidth: 0
    implicitHeight: innerCol.implicitHeight + cardRoot.cardPadding * 2
    radius: Theme.radiusSm
    color: cardRoot.cardColor
    border.width: 1
    border.color: cardRoot.cardBorderColor
    Behavior on color { ColorAnimation { duration: Theme.animNormal } }
    Behavior on border.color { ColorAnimation { duration: Theme.animNormal } }

    ColumnLayout {
        id: innerCol
        anchors { left: parent.left; right: parent.right; top: parent.top; margins: cardRoot.cardPadding }
        spacing: cardRoot.contentSpacing

        MText {
            visible: cardRoot.heading.length > 0
            Layout.fillWidth: true
            text: cardRoot.heading
            color: cardRoot.headingColor
            fontSize: Theme.fontSizeMd
            fontWeight: Theme.weightEmphasis
            wrap: true
        }

        MText {
            visible: cardRoot.bodyText.length > 0
            Layout.fillWidth: true
            text: cardRoot.bodyText
            color: cardRoot.bodyColor
            fontSize: Theme.fontSizeSm
            wrap: true
            maxLines: 0
        }

        Repeater {
            model: cardRoot.bullets
            delegate: MText {
                id: bLine
                required property var modelData
                readonly property bool isObj: typeof bLine.modelData === "object" && bLine.modelData !== null
                Layout.fillWidth: true
                text: bLine.isObj ? String(bLine.modelData.text || "") : String(bLine.modelData)
                color: bLine.isObj
                    ? (bLine.modelData.tone === "error" || bLine.modelData.danger === true
                        ? Theme.statusError
                        : (bLine.modelData.tone === "busy" ? Theme.statusBusy : Theme.textSecondary))
                    : Theme.textSecondary
                fontSize: Theme.fontSizeXs
                wrap: true
                maxLines: 0
            }
        }

        Rectangle {
            visible: cardRoot.previewHeader.length > 0 || (cardRoot.previewLines && cardRoot.previewLines.length > 0)
            Layout.fillWidth: true
            implicitHeight: 1
            color: Theme.borderSubtle
        }

        MText {
            visible: cardRoot.previewHeader.length > 0
            Layout.fillWidth: true
            text: cardRoot.previewHeader
            color: Theme.textSecondary
            fontSize: Theme.fontSizeXs
            fontWeight: Theme.weightEmphasis
        }

        Repeater {
            model: cardRoot.previewLines
            delegate: MText {
                required property string modelData
                Layout.fillWidth: true
                text: modelData
                color: Theme.textBody
                fontSize: Theme.fontSizeXs
                elideRight: true
            }
        }
    }
}
