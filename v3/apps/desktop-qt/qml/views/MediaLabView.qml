pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

Item {
    id: root

    property bool usePreviewMode: false
    property var inspectedSample: null

    function imageUrl(key: string, forcePreview: bool): string {
        if (!key || key.length === 0)
            return ""
        const scheme = (forcePreview || root.usePreviewMode) ? "miaopic-preview" : "miaopic-thumb"
        return "image://" + scheme + "/" + key + "?rev=" + MediaLabController.reloadRevision
    }

    function activeKind(): string {
        return root.usePreviewMode ? "preview" : "thumb"
    }

    // 实时测量 GUI 主线程帧间隔，验证大 PSD 解码期间主线程零阻塞
    FrameAnimation {
        id: guiMeter
        running: root.visible
        property double smoothedMs: 16.6
        onTriggered: {
            const ms = frameTime * 1000.0
            if (ms > 0.1 && ms < 250.0) {
                smoothedMs = smoothedMs * 0.85 + ms * 0.15
            }
        }
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: Theme.spacingMd

        // 顶部工具栏
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: toolbarRow.implicitHeight + 20
            radius: Theme.radiusMd
            color: Theme.bgSurface
            border.width: 1
            border.color: Theme.borderSubtle

            RowLayout {
                id: toolbarRow
                anchors.fill: parent
                anchors.margins: 10
                spacing: Theme.spacingSm

                // 模式切换：缩略图 vs 高清预览
                Rectangle {
                    implicitWidth: modeRow.implicitWidth + 8
                    implicitHeight: 32
                    radius: Theme.radiusSm
                    color: Theme.bgElevated
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        id: modeRow
                        anchors.centerIn: parent
                        spacing: 4

                        Button {
                            id: thumbModeBtn
                            text: "缩略图 (400px)"
                            onClicked: root.usePreviewMode = false
                            contentItem: Text {
                                text: thumbModeBtn.text
                                color: !root.usePreviewMode ? Theme.textOnAccent : Theme.textSecondary
                                font.pixelSize: Theme.fontSizeXs
                                font.variableAxes: !root.usePreviewMode ? Theme.fontAxesEmphasis : Theme.fontAxesRegular
                                horizontalAlignment: Text.AlignHCenter
                                verticalAlignment: Text.AlignVCenter
                            }
                            background: Rectangle {
                                implicitWidth: 102
                                implicitHeight: 26
                                radius: 4
                                color: !root.usePreviewMode ? Theme.accent : "transparent"
                            }
                        }

                        Button {
                            id: previewModeBtn
                            text: "高清预览 (2560px)"
                            onClicked: root.usePreviewMode = true
                            contentItem: Text {
                                text: previewModeBtn.text
                                color: root.usePreviewMode ? Theme.textOnAccent : Theme.textSecondary
                                font.pixelSize: Theme.fontSizeXs
                                font.variableAxes: root.usePreviewMode ? Theme.fontAxesEmphasis : Theme.fontAxesRegular
                                horizontalAlignment: Text.AlignHCenter
                                verticalAlignment: Text.AlignVCenter
                            }
                            background: Rectangle {
                                implicitWidth: 118
                                implicitHeight: 26
                                radius: 4
                                color: root.usePreviewMode ? Theme.accent : "transparent"
                            }
                        }
                    }
                }

                Button {
                    id: coldReloadBtn
                    text: "清空缓存冷解码"
                    onClicked: MediaLabController.clearCacheAndReload()
                    contentItem: Text {
                        text: coldReloadBtn.text
                        color: Theme.textBody
                        font.pixelSize: Theme.fontSizeXs
                        horizontalAlignment: Text.AlignHCenter
                        verticalAlignment: Text.AlignVCenter
                    }
                    background: Rectangle {
                        implicitWidth: 116
                        implicitHeight: 32
                        radius: Theme.radiusSm
                        color: coldReloadBtn.hovered ? Theme.bgHover : Theme.bgElevated
                        border.width: 1
                        border.color: Theme.borderSubtle
                    }
                }

                Button {
                    id: cacheReloadBtn
                    text: "缓存重载"
                    onClicked: MediaLabController.reloadAll()
                    contentItem: Text {
                        text: cacheReloadBtn.text
                        color: Theme.textBody
                        font.pixelSize: Theme.fontSizeXs
                        horizontalAlignment: Text.AlignHCenter
                        verticalAlignment: Text.AlignVCenter
                    }
                    background: Rectangle {
                        implicitWidth: 82
                        implicitHeight: 32
                        radius: Theme.radiusSm
                        color: cacheReloadBtn.hovered ? Theme.bgHover : Theme.bgElevated
                        border.width: 1
                        border.color: Theme.borderSubtle
                    }
                }

                Button {
                    id: cancelBurstBtn
                    text: "并发取消测试"
                    onClicked: MediaLabController.triggerCancelBurst()
                    contentItem: Text {
                        text: cancelBurstBtn.text
                        color: Theme.textBody
                        font.pixelSize: Theme.fontSizeXs
                        horizontalAlignment: Text.AlignHCenter
                        verticalAlignment: Text.AlignVCenter
                    }
                    background: Rectangle {
                        implicitWidth: 104
                        implicitHeight: 32
                        radius: Theme.radiusSm
                        color: cancelBurstBtn.hovered ? Theme.bgHover : Theme.bgElevated
                        border.width: 1
                        border.color: Theme.borderSubtle
                    }
                }

                Item { Layout.fillWidth: true }

                Rectangle {
                    implicitWidth: tier2Label.implicitWidth + 16
                    implicitHeight: 28
                    radius: Theme.radiusSm
                    color: Theme.bgElevated
                    border.width: 1
                    border.color: Theme.borderSubtle

                    Text {
                        id: tier2Label
                        anchors.centerIn: parent
                        text: MediaLabController.tier2Summary
                        color: MediaLabController.tier2Available ? Theme.statusOk : Theme.textSecondary
                        font.pixelSize: Theme.fontSizeXs
                    }
                }

                Rectangle {
                    implicitWidth: 18
                    implicitHeight: 18
                    radius: 4
                    color: "transparent"
                    border.width: 2
                    border.color: Theme.statusOk

                    RotationAnimation on rotation {
                        from: 0
                        to: 360
                        duration: 1200
                        loops: Animation.Infinite
                        running: root.visible
                    }
                }

                Text {
                    text: "GUI " + guiMeter.smoothedMs.toFixed(1) + "ms"
                    color: Theme.textSecondary
                    font.pixelSize: Theme.fontSizeXs
                }
            }
        }

        // 样本网格
        GridView {
            id: grid
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            model: MediaLabController.samples
            cellWidth: Math.max(210, Math.floor(width / Math.max(1, Math.floor(width / 228))))
            cellHeight: 248

            ScrollBar.vertical: ScrollBar {
                policy: ScrollBar.AsNeeded
            }

            delegate: MediaFixtureCard {
                required property var modelData
                width: grid.cellWidth
                height: grid.cellHeight
                sample: modelData
                activeKind: root.activeKind()
                imageSource: root.imageUrl(modelData.key, false)
                onInspected: (s) => { root.inspectedSample = s }
            }
        }
    }

    // 高清预览浮层（走 image://miaopic-preview/...）
    MediaPreviewDialog {
        anchors.fill: parent
        z: 10
        sample: root.inspectedSample
        previewSource: root.inspectedSample ? root.imageUrl(root.inspectedSample.key, true) : ""
        onDismissed: root.inspectedSample = null
    }
}
