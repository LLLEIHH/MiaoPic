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
    spacing: 4

    MButton {
        text: "大图"
        compact: true
        onClicked: transferRow.requestOpenLightbox()
    }

    MButton {
        text: "复制位图"
        compact: true
        enabled: !transferRow.isOffline && !TransferController.busyCopy
        onClicked: TransferController.copyBitmapToClipboard(transferRow.assetId)
    }

    Rectangle {
        id: dragOutBox
        Layout.fillWidth: true
        implicitHeight: Theme.controlHeightSm
        radius: Theme.radiusSm
        color: dragOutMouse.containsMouse ? Theme.bgHover : Theme.bgElevated
        border.width: 1
        border.color: dragOutMouse.containsMouse ? Theme.accent : Theme.borderSubtle
        opacity: transferRow.isOffline ? 0.45 : 1.0

        MText {
            anchors.centerIn: parent
            text: "↗ 拖出原图"
            color: Theme.textPrimary
            fontSize: Theme.fontSizeXs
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
    }

    MIconButton {
        visible: SyncController.isManagedLibrary && SyncController.remotePath.length > 0
        iconText: "↓"
        tooltipText: "按需从远端同步拉取原图（BLAKE3 校验）"
        buttonSize: 24
        enabled: transferRow.assetId.length > 0 && !SyncController.syncing
        onClicked: SyncController.fetchOriginal(transferRow.assetId)
    }

    MIconButton {
        iconText: "📂"
        tooltipText: "在资源管理器中定位原图"
        buttonSize: 24
        enabled: !transferRow.isOffline
        onClicked: TransferController.revealInExplorer(transferRow.assetId)
    }

    MIconButton {
        iconText: "↗"
        tooltipText: "使用系统默认程序打开原图"
        buttonSize: 24
        enabled: !transferRow.isOffline
        onClicked: TransferController.openWithDefaultApp(transferRow.assetId)
    }
}
