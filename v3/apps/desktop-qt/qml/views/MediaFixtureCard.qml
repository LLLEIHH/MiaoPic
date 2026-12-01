pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

Item {
    id: cardRoot

    required property var sample
    required property string activeKind
    required property string imageSource
    signal inspected(var sampleData)

    readonly property var loadState: {
        void MediaLabController.stateRevision
        return MediaLabController.stateFor(cardRoot.sample.key, cardRoot.activeKind)
    }
    readonly property string st: loadState.status ?? "idle"

    Rectangle {
        anchors.fill: parent
        anchors.margins: 6
        radius: Theme.radiusMd
        color: cardMouse.containsMouse ? Theme.bgHover : Theme.bgElevated
        border.width: 1
        border.color: {
            if (cardRoot.st === "offline") return Theme.statusBusy
            if (cardRoot.st === "corrupt" || cardRoot.st === "error") return Theme.statusError
            return cardMouse.containsMouse ? Theme.borderStrong : Theme.borderSubtle
        }

        ColumnLayout {
            anchors.fill: parent
            anchors.margins: 10
            spacing: 8

            // 图像画布区（纯中性灰底，不干扰校色）
            Rectangle {
                Layout.fillWidth: true
                Layout.fillHeight: true
                radius: Theme.radiusSm
                color: Theme.bgCanvas
                clip: true

                Image {
                    id: thumbImg
                    anchors.fill: parent
                    anchors.margins: 4
                    asynchronous: true
                    cache: false
                    fillMode: Image.PreserveAspectFit
                    smooth: true
                    mipmap: true
                    source: cardRoot.imageSource
                }

                // 加载中 / 离线卷 / 损坏状态反馈覆层
                ColumnLayout {
                    anchors.centerIn: parent
                    spacing: 6
                    visible: thumbImg.status === Image.Loading
                             || thumbImg.status === Image.Error
                             || cardRoot.st === "offline"
                             || cardRoot.st === "corrupt"

                    Text {
                        Layout.alignment: Qt.AlignHCenter
                        text: {
                            if (cardRoot.st === "offline") return "离线卷"
                            if (cardRoot.st === "corrupt") return "文件损坏"
                            if (thumbImg.status === Image.Loading) return "解码生成中..."
                            return cardRoot.loadState.errorCode || "加载失败"
                        }
                        color: {
                            if (cardRoot.st === "offline") return Theme.statusBusy
                            if (cardRoot.st === "corrupt" || thumbImg.status === Image.Error)
                                return Theme.statusError
                            return Theme.textSecondary
                        }
                        font.pixelSize: Theme.fontSizeMd
                        font.variableAxes: Theme.fontAxesRegular
                    }

                    Text {
                        Layout.alignment: Qt.AlignHCenter
                        Layout.maximumWidth: 180
                        visible: (cardRoot.loadState.errorMessage ?? "").length > 0
                        text: cardRoot.loadState.errorMessage ?? ""
                        color: Theme.textMuted
                        font.pixelSize: Theme.fontSizeXs
                        horizontalAlignment: Text.AlignHCenter
                        wrapMode: Text.Wrap
                    }
                }

                // 右上角缓存/耗时微标
                Rectangle {
                    visible: cardRoot.st === "ready"
                    anchors.top: parent.top
                    anchors.right: parent.right
                    anchors.margins: 6
                    width: perfText.implicitWidth + 10
                    height: 20
                    radius: 4
                    color: Theme.badgeScrim
                    border.width: 1
                    border.color: Theme.borderSubtle

                    Text {
                        id: perfText
                        anchors.centerIn: parent
                        text: (cardRoot.loadState.fromCache ? "缓存 " : "解码 ")
                              + Number(cardRoot.loadState.elapsedMs ?? 0).toFixed(1) + "ms"
                        color: cardRoot.loadState.fromCache ? Theme.statusOk : Theme.textBody
                        font.pixelSize: Theme.fontSizeXs
                    }
                }
            }

            // 固定高度底栏信息
            ColumnLayout {
                Layout.fillWidth: true
                spacing: 2

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6

                    Text {
                        Layout.fillWidth: true
                        text: cardRoot.sample.title
                        color: Theme.textBody
                        font.pixelSize: Theme.fontSizeMd
                        font.variableAxes: Theme.fontAxesRegular
                        elide: Text.ElideRight
                    }

                    Text {
                        text: cardRoot.st === "ready"
                              ? ((cardRoot.loadState.width ?? 0) + "×" + (cardRoot.loadState.height ?? 0))
                              : cardRoot.st
                        color: Theme.textSecondary
                        font.pixelSize: Theme.fontSizeXs
                    }
                }

                Text {
                    Layout.fillWidth: true
                    text: cardRoot.sample.tag + " · " + cardRoot.sample.fileName
                    color: Theme.textMuted
                    font.pixelSize: Theme.fontSizeXs
                    elide: Text.ElideRight
                }
            }
        }

        MouseArea {
            id: cardMouse
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: cardRoot.sample.simulatedError ? Qt.ArrowCursor : Qt.PointingHandCursor
            onClicked: {
                if (!cardRoot.sample.simulatedError) {
                    cardRoot.inspected(cardRoot.sample)
                }
            }
        }
    }
}
