pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

RowLayout {
    id: transferRow

    property string assetId: ""
    property bool isOffline: false

    signal requestOpenLightbox()

    Layout.fillWidth: true
    Layout.minimumWidth: 0
    spacing: 4

    MButton {
        text: "大图"
        variant: "default"
        compact: true
        pill: true
        onClicked: transferRow.requestOpenLightbox()
    }

    MButton {
        text: "复制"
        variant: "ghost"
        compact: true
        pill: true
        enabled: !transferRow.isOffline && !TransferController.busyCopy
        onClicked: TransferController.copyBitmapToClipboard(transferRow.assetId)
    }

    Rectangle {
        id: dragOutBox
        implicitWidth: Math.max(dragOutLbl.implicitWidth + 16, 36)
        implicitHeight: Theme.controlHeightSm
        radius: Math.round(height * 0.5)
        color: dragOutMouse.pressed ? Theme.bgPressed : (dragOutMouse.containsMouse ? Theme.bgHover : Theme.bgChip)
        opacity: transferRow.isOffline ? 0.45 : 1.0
        scale: (dragOutMouse.pressed && !transferRow.isOffline) ? 0.96 : 1.0
        clip: true
        Behavior on color { ColorAnimation { duration: Theme.animMicro } }
        Behavior on scale { NumberAnimation { duration: Theme.animInstant; easing.type: Easing.OutCubic } }

        MText {
            id: dragOutLbl
            anchors.centerIn: parent
            text: "↗ 拖出"
            color: dragOutMouse.containsMouse ? Theme.textPrimary : Theme.textBody
            fontSize: Theme.fontSizeXs
            fontWeight: Theme.weightRegular
            horizontalAlignment: Qt.AlignHCenter
            elideRight: true
        }

        MouseArea {
            id: dragOutMouse
            anchors.fill: parent
            hoverEnabled: true
            enabled: !transferRow.isOffline && transferRow.assetId.length > 0
            cursorShape: Qt.OpenHandCursor
            property real sx: 0
            property real sy: 0
            property bool fired: false

            onPressed: (m) => { sx = m.x; sy = m.y; fired = false }
            onPositionChanged: (m) => {
                if (!pressed || fired) return
                if (Math.abs(m.x - sx) >= 4 || Math.abs(m.y - sy) >= 4) {
                    fired = true
                    TransferController.startExternalFileDrag([transferRow.assetId], dragOutBox)
                }
            }
        }

        MTooltip { visible: dragOutMouse.containsMouse && !transferRow.isOffline; text: "按住拖出原图到外部软件" }
    }

    Item {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
    }

    MIconButton {
        visible: SyncController.isManagedLibrary && SyncController.remotePath.length > 0
        iconText: "↓"
        tooltipText: "下载远端原图"
        buttonSize: 26
        circular: true
        enabled: transferRow.assetId.length > 0 && !SyncController.syncing
        onClicked: SyncController.fetchOriginal(transferRow.assetId)
    }

    MIconButton {
        iconName: "folder"
        iconSize: 14
        tooltipText: "在文件夹中显示"
        buttonSize: 26
        circular: true
        enabled: !transferRow.isOffline
        onClicked: TransferController.revealInExplorer(transferRow.assetId)
    }

    MIconButton {
        iconName: "external"
        iconSize: 13
        tooltipText: "默认应用打开"
        buttonSize: 26
        circular: true
        enabled: !transferRow.isOffline
        onClicked: TransferController.openWithDefaultApp(transferRow.assetId)
    }
}
