// DockNoticeBanner.qml — 底部 Dock 栏上方半透明圆角矩形导出成功轻提示
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: noticeRoot

    property Item backdropSource: null
    property string message: ""
    property int triggerSeq: 0
    property real maxWidth: 520
    property bool shown: false
    property int glassEpoch: 0

    Component.onCompleted: {
        if (noticeRoot.triggerSeq > 0 && noticeRoot.message.length > 0) {
            noticeRoot.shown = true
            noticeRoot.glassEpoch += 1
            hideTimer.restart()
        }
    }

    onTriggerSeqChanged: {
        if (noticeRoot.message.length > 0) {
            noticeRoot.shown = true
            noticeRoot.glassEpoch += 1
            hideTimer.restart()
        }
    }
    onXChanged: if (noticeRoot.shown) noticeRoot.glassEpoch += 1
    onYChanged: if (noticeRoot.shown) noticeRoot.glassEpoch += 1
    onWidthChanged: if (noticeRoot.shown) noticeRoot.glassEpoch += 1
    onHeightChanged: if (noticeRoot.shown) noticeRoot.glassEpoch += 1

    Connections {
        target: AppShellController
        function onThemeChanged(): void { if (noticeRoot.shown) noticeRoot.glassEpoch += 1 }
        function onAccentPresetChanged(): void { if (noticeRoot.shown) noticeRoot.glassEpoch += 1 }
    }

    implicitWidth: Math.min(noticeRoot.maxWidth, contentRow.implicitWidth + 28)
    implicitHeight: 36
    width: implicitWidth
    height: implicitHeight
    visible: opacity > 0.01
    opacity: noticeRoot.shown ? 1.0 : 0.0

    transform: Translate {
        y: noticeRoot.shown ? 0 : 8
        Behavior on y {
            NumberAnimation { duration: noticeRoot.shown ? Theme.animFast : Theme.animExit; easing.type: Easing.OutCubic }
        }
    }

    Behavior on opacity {
        NumberAnimation { duration: noticeRoot.shown ? Theme.animFast : Theme.animExit; easing.type: Easing.OutCubic }
    }

    Timer {
        id: hideTimer
        interval: 3200
        repeat: false
        onTriggered: noticeRoot.shown = false
    }

    GlassSurface {
        anchors.fill: parent
        backdropSource: noticeRoot.backdropSource
        liveBackdrop: false
        captureEpoch: noticeRoot.glassEpoch
        tintColor: Theme.glassHud
        borderColor: Theme.borderHud
        cornerRadius: Math.round(height * 0.5)
        enableShadow: true
        enableHighlight: true
    }

    RowLayout {
        id: contentRow
        anchors.verticalCenter: parent.verticalCenter
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.leftMargin: 14
        anchors.rightMargin: 14
        spacing: 8

        Rectangle {
            Layout.alignment: Qt.AlignVCenter
            implicitWidth: 7
            implicitHeight: 7
            radius: 4
            color: Theme.statusOk
        }

        MText {
            Layout.fillWidth: true
            Layout.alignment: Qt.AlignVCenter
            text: noticeRoot.message
            color: Theme.textPrimary
            fontSize: Theme.fontSizeSm
            fontWeight: Theme.weightRegular
            elideRight: true
        }
    }
}
