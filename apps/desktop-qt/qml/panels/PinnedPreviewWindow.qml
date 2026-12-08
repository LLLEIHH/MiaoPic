pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Window {
    id: pinWin

    property string assetId: ""
    property real imgZoom: 1.0
    property real winOpacity: 1.0
    property int metaRev: 0

    readonly property var meta: (assetId.length > 0 && metaRev >= 0) ? LibraryController.assetById(assetId) : ({})

    onClosing: {
        pinWin.assetId = ""
    }

    Connections {
        target: LibraryController
        function onSnapshotChanged(): void {
            pinWin.metaRev += 1
            if (pinWin.visible && pinWin.assetId.length > 0 && (!pinWin.meta || !pinWin.meta.id)) {
                pinWin.close()
            }
        }
    }

    function openAsset(id: string): void {
        if (!id || id.length === 0) return
        pinWin.assetId = id
        pinWin.imgZoom = 1.0
        pinWin.winOpacity = 1.0
        pinWin.show()
        pinWin.raise()
    }

    width: 460
    height: 460
    minimumWidth: 220
    minimumHeight: 220
    visible: false
    opacity: pinWin.winOpacity
    color: Theme.bgCanvas
    flags: Qt.Window | Qt.WindowStaysOnTopHint | Qt.FramelessWindowHint
    title: "置顶参考图"

    Rectangle {
        anchors.fill: parent
        color: Theme.bgCanvas
        border.width: 1
        border.color: Theme.borderStrong

        ColumnLayout {
            anchors.fill: parent
            spacing: 0

            // 极简拖拽标题栏
            Rectangle {
                Layout.fillWidth: true
                implicitHeight: 30
                color: Theme.bgChrome

                MouseArea {
                    anchors.fill: parent
                    onPressed: pinWin.startSystemMove()
                }

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 8
                    anchors.rightMargin: 6
                    spacing: 4

                    MText {
                        Layout.fillWidth: true
                        text: "📌 " + (pinWin.meta && pinWin.meta.fileName ? String(pinWin.meta.fileName) : "置顶参考")
                        color: Theme.textPrimary
                        fontSize: Theme.fontSizeXs
                        elideRight: true
                    }

                    MButton {
                        text: Math.round(pinWin.winOpacity * 100) + "%"
                        compact: true
                        variant: "ghost"
                        onClicked: {
                            if (pinWin.winOpacity > 0.9) pinWin.winOpacity = 0.72
                            else if (pinWin.winOpacity > 0.6) pinWin.winOpacity = 0.45
                            else pinWin.winOpacity = 1.0
                        }
                    }

                    MIconButton {
                        iconText: "✕"
                        tooltipText: "关闭置顶窗口"
                        buttonSize: 22
                        onClicked: pinWin.close()
                    }
                }
            }

            Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

            Item {
                Layout.fillWidth: true
                Layout.fillHeight: true
                clip: true

                Image {
                    anchors.centerIn: parent
                    width: parent.width * pinWin.imgZoom
                    height: parent.height * pinWin.imgZoom
                    asynchronous: true
                    cache: false
                    smooth: true
                    fillMode: Image.PreserveAspectFit
                    sourceSize: Qt.size(2560, 2560)
                    source: (pinWin.visible && pinWin.meta && pinWin.meta.previewUrl) ? String(pinWin.meta.previewUrl) : ""
                }

                MouseArea {
                    anchors.fill: parent
                    onPressed: pinWin.startSystemMove()
                    onDoubleClicked: pinWin.imgZoom = 1.0
                    onWheel: (w) => {
                        const f = w.angleDelta.y > 0 ? 1.15 : (1.0 / 1.15)
                        pinWin.imgZoom = Math.max(0.5, Math.min(8.0, pinWin.imgZoom * f))
                    }
                }
            }
        }

        // 无边框置顶窗口八向边缘缩放热区（避免 `Qt.FramelessWindowHint` 下无法拉伸窗口）
        MouseArea {
            anchors.left: parent.left; anchors.top: parent.top; anchors.bottom: parent.bottom
            anchors.topMargin: 8; anchors.bottomMargin: 8; width: 6; z: 20
            cursorShape: Qt.SizeHorCursor
            onPressed: pinWin.startSystemResize(Qt.LeftEdge)
        }
        MouseArea {
            anchors.right: parent.right; anchors.top: parent.top; anchors.bottom: parent.bottom
            anchors.topMargin: 8; anchors.bottomMargin: 8; width: 6; z: 20
            cursorShape: Qt.SizeHorCursor
            onPressed: pinWin.startSystemResize(Qt.RightEdge)
        }
        MouseArea {
            anchors.top: parent.top; anchors.left: parent.left; anchors.right: parent.right
            anchors.leftMargin: 8; anchors.rightMargin: 8; height: 6; z: 20
            cursorShape: Qt.SizeVerCursor
            onPressed: pinWin.startSystemResize(Qt.TopEdge)
        }
        MouseArea {
            anchors.bottom: parent.bottom; anchors.left: parent.left; anchors.right: parent.right
            anchors.leftMargin: 8; anchors.rightMargin: 8; height: 6; z: 20
            cursorShape: Qt.SizeVerCursor
            onPressed: pinWin.startSystemResize(Qt.BottomEdge)
        }
        MouseArea {
            anchors.left: parent.left; anchors.top: parent.top; width: 8; height: 8; z: 21
            cursorShape: Qt.SizeFDiagCursor
            onPressed: pinWin.startSystemResize(Qt.LeftEdge | Qt.TopEdge)
        }
        MouseArea {
            anchors.right: parent.right; anchors.top: parent.top; width: 8; height: 8; z: 21
            cursorShape: Qt.SizeBDiagCursor
            onPressed: pinWin.startSystemResize(Qt.RightEdge | Qt.TopEdge)
        }
        MouseArea {
            anchors.left: parent.left; anchors.bottom: parent.bottom; width: 8; height: 8; z: 21
            cursorShape: Qt.SizeBDiagCursor
            onPressed: pinWin.startSystemResize(Qt.LeftEdge | Qt.BottomEdge)
        }
        MouseArea {
            anchors.right: parent.right; anchors.bottom: parent.bottom; width: 8; height: 8; z: 21
            cursorShape: Qt.SizeFDiagCursor
            onPressed: pinWin.startSystemResize(Qt.RightEdge | Qt.BottomEdge)
        }
    }
}
