pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

Rectangle {
    id: previewOverlay

    property var sample: null
    property string previewSource: ""
    signal dismissed()

    visible: previewOverlay.sample !== null
    color: Theme.previewScrim

    readonly property var previewState: {
        void MediaLabController.stateRevision
        if (!previewOverlay.sample)
            return ({})
        return MediaLabController.stateFor(previewOverlay.sample.key, "preview")
    }

    MouseArea {
        anchors.fill: parent
        onClicked: previewOverlay.dismissed()
    }

    Rectangle {
        anchors.centerIn: parent
        width: Math.min(parent.width - 48, 860)
        height: Math.min(parent.height - 48, 560)
        radius: Theme.radiusLg
        color: Theme.bgSurface
        border.width: 1
        border.color: Theme.borderStrong

        MouseArea {
            anchors.fill: parent
        }

        ColumnLayout {
            anchors.fill: parent
            anchors.margins: Theme.spacingMd
            spacing: Theme.spacingSm

            RowLayout {
                Layout.fillWidth: true

                Text {
                    text: previewOverlay.sample
                          ? (previewOverlay.sample.title + " · " + previewOverlay.sample.fileName)
                          : ""
                    color: Theme.textPrimary
                    font.pixelSize: Theme.fontSizeLg
                    font.variableAxes: Theme.fontAxesEmphasis
                }

                Item { Layout.fillWidth: true }

                Button {
                    id: closePreviewBtn
                    text: "关闭"
                    onClicked: previewOverlay.dismissed()
                    contentItem: Text {
                        text: closePreviewBtn.text
                        color: Theme.textPrimary
                        font.pixelSize: Theme.fontSizeSm
                        horizontalAlignment: Text.AlignHCenter
                        verticalAlignment: Text.AlignVCenter
                    }
                    background: Rectangle {
                        implicitWidth: 64
                        implicitHeight: 28
                        radius: Theme.radiusSm
                        color: closePreviewBtn.hovered ? Theme.bgHover : Theme.bgElevated
                        border.width: 1
                        border.color: Theme.borderSubtle
                    }
                }
            }

            Rectangle {
                Layout.fillWidth: true
                Layout.fillHeight: true
                radius: Theme.radiusMd
                color: Theme.bgCanvas
                border.width: 1
                border.color: Theme.borderSubtle

                Image {
                    anchors.fill: parent
                    anchors.margins: 12
                    asynchronous: true
                    cache: false
                    fillMode: Image.PreserveAspectFit
                    smooth: true
                    source: previewOverlay.previewSource
                }
            }

            Text {
                Layout.fillWidth: true
                color: Theme.textSecondary
                font.pixelSize: Theme.fontSizeSm
                text: {
                    const st = previewOverlay.previewState
                    if (!st || st.status !== "ready")
                        return "高清预览通道：image://miaopic-preview/...（加载中）"
                    return "高清预览：" + st.width + "×" + st.height
                           + " | 原始尺寸：" + st.naturalWidth + "×" + st.naturalHeight
                           + " | 色彩：" + (st.colorMode || "RGB") + " " + (st.bitDepth || 8) + "-bit"
                           + " | " + (st.fromCache ? "命中磁盘缓存" : "冷解码")
                           + " " + Number(st.elapsedMs ?? 0).toFixed(1) + "ms"
                }
            }
        }
    }
}
