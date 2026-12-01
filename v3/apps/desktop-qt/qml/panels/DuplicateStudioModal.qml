// DuplicateStudioModal.qml — MiaoPic v3 全库精确重复（BLAKE3）与视觉相似（pHash）清理工作室
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

MModal {
    id: dupModal

    title: "重复与相似图清理工作室"
    dialogWidth: 780

    property string scanMode: "exact" // "exact" | "similar"
    property int hammingDist: 8

    function openStudio(): void {
        dupModal.open = true
        StudioController.scanDuplicates(dupModal.scanMode, dupModal.hammingDist)
    }

    // 顶栏：模式切换 + 相似度阈值 + 一键智能清理
    RowLayout {
        Layout.fillWidth: true
        spacing: 8

        MButton {
            text: "BLAKE3 精确重复"
            compact: true
            active: dupModal.scanMode === "exact"
            onClicked: {
                dupModal.scanMode = "exact"
                StudioController.scanDuplicates("exact", dupModal.hammingDist)
            }
        }

        MButton {
            text: "pHash 视觉相似"
            compact: true
            active: dupModal.scanMode === "similar"
            onClicked: {
                dupModal.scanMode = "similar"
                StudioController.scanDuplicates("similar", dupModal.hammingDist)
            }
        }

        RowLayout {
            visible: dupModal.scanMode === "similar"
            spacing: 4
            MText { text: "阈值:"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
            Repeater {
                model: [4, 8, 12]
                delegate: MButton {
                    required property int modelData
                    text: "≤" + modelData
                    compact: true
                    active: dupModal.hammingDist === modelData
                    onClicked: {
                        dupModal.hammingDist = modelData
                        StudioController.scanDuplicates("similar", modelData)
                    }
                }
            }
        }

        Item { Layout.fillWidth: true }

        MButton {
            text: StudioController.duplicateScanning ? "扫描中..." : "重新扫描"
            compact: true
            enabled: !StudioController.duplicateScanning
            onClicked: StudioController.scanDuplicates(dupModal.scanMode, dupModal.hammingDist)
        }
    }

    // 汇总横幅
    Rectangle {
        Layout.fillWidth: true
        implicitHeight: 38
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            anchors.fill: parent
            anchors.leftMargin: 10
            anchors.rightMargin: 10
            spacing: 10

            MText {
                Layout.fillWidth: true
                text: StudioController.duplicateScanning
                    ? "正在用 Rust 并行扫描全库重复素材..."
                    : (StudioController.duplicateGroupCount > 0
                        ? ("发现 " + StudioController.duplicateGroupCount + " 组重复 · "
                            + StudioController.duplicateRedundantCount + " 项冗余副本 · 预计可释放 "
                            + StudioController.duplicateReclaimableText)
                        : "太棒了！当前模式下未发现任何重复素材")
                color: StudioController.duplicateGroupCount > 0 ? Theme.textEmphasis : Theme.statusOk
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightEmphasis
            }

            MButton {
                visible: StudioController.duplicateRedundantCount > 0 && !LibraryController.readOnly
                text: "✦ 智能保留最高清 · 清理其余 " + StudioController.duplicateRedundantCount + " 项"
                compact: true
                variant: "primary"
                onClicked: {
                    const ids = StudioController.recommendedRedundantIds()
                    if (ids.length > 0) {
                        OrganizeController.removeAssets(ids, LibraryController.libraryMode === "indexed" ? "index_only" : "trash")
                        AppShellController.showToast("已将 " + ids.length + " 项冗余副本移入回收站", "ok")
                        Qt.callLater(() => StudioController.scanDuplicates(dupModal.scanMode, dupModal.hammingDist))
                    }
                }
            }
        }
    }

    // 分组列表
    Flickable {
        Layout.fillWidth: true
        Layout.preferredHeight: 390
        contentHeight: groupsCol.implicitHeight + 8
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        ScrollBar.vertical: MScrollBar {}

        ColumnLayout {
            id: groupsCol
            width: parent.width - 10
            spacing: 10

            Repeater {
                model: StudioController.duplicateGroups
                delegate: Rectangle {
                    id: grpCard
                    required property int index
                    required property var modelData

                    Layout.fillWidth: true
                    implicitHeight: grpCol.implicitHeight + 16
                    radius: Theme.radiusCard
                    color: Theme.bgCard
                    border.width: 1
                    border.color: Theme.borderCard

                    ColumnLayout {
                        id: grpCol
                        anchors.fill: parent
                        anchors.margins: 8
                        spacing: 8

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6
                            MPill { label: "组 #" + (grpCard.index + 1); active: true }
                            MText {
                                Layout.fillWidth: true
                                text: (grpCard.modelData.items ? grpCard.modelData.items.length : 0)
                                    + " 张 · 可释放 " + String(grpCard.modelData.reclaimableText || "0 B")
                                color: Theme.textSecondary
                                fontSize: Theme.fontSizeXs
                            }
                        }

                        Flow {
                            Layout.fillWidth: true
                            spacing: 8

                            Repeater {
                                model: grpCard.modelData.items ? grpCard.modelData.items : []
                                delegate: Rectangle {
                                    id: itemTile
                                    required property var modelData
                                    readonly property bool keep: itemTile.modelData.recommendedKeep === true

                                    width: 170
                                    height: 162
                                    radius: Theme.radiusSm
                                    color: Theme.bgInput
                                    border.width: itemTile.keep ? 2 : 1
                                    border.color: itemTile.keep ? Theme.statusOk : Theme.borderSubtle
                                    clip: true

                                    ColumnLayout {
                                        anchors.fill: parent
                                        anchors.margins: 6
                                        spacing: 4

                                        Item {
                                            Layout.fillWidth: true
                                            Layout.preferredHeight: 92
                                            Image {
                                                anchors.fill: parent
                                                asynchronous: true
                                                cache: true
                                                smooth: true
                                                fillMode: Image.PreserveAspectFit
                                                source: String(itemTile.modelData.thumbUrl || "")
                                            }
                                            Rectangle {
                                                visible: itemTile.keep
                                                anchors.top: parent.top
                                                anchors.left: parent.left
                                                width: keepLbl.implicitWidth + 10
                                                height: 20
                                                radius: Theme.radiusXs
                                                color: Theme.statusOk
                                                MText {
                                                    id: keepLbl
                                                    anchors.centerIn: parent
                                                    text: "推荐保留"
                                                    color: "#FFFFFF"
                                                    fontSize: Theme.fontSizeXs
                                                    fontWeight: Theme.weightEmphasis
                                                }
                                            }
                                        }

                                        MText {
                                            Layout.fillWidth: true
                                            text: String(itemTile.modelData.fileName || "")
                                            color: Theme.textBody
                                            fontSize: Theme.fontSizeXs
                                            elideRight: true
                                        }

                                        RowLayout {
                                            Layout.fillWidth: true
                                            spacing: 4
                                            Text {
                                                Layout.fillWidth: true
                                                text: String(itemTile.modelData.dimensions || "—") + " · " + String(itemTile.modelData.fileSizeText || "")
                                                color: Theme.textMuted
                                                font.family: Theme.fontMono
                                                font.pixelSize: Theme.fontSizeXs
                                                elide: Text.ElideRight
                                            }
                                            MButton {
                                                visible: !itemTile.keep && !LibraryController.readOnly
                                                text: "删除"
                                                compact: true
                                                variant: "danger"
                                                onClicked: {
                                                    OrganizeController.removeAssets([String(itemTile.modelData.id)], LibraryController.libraryMode === "indexed" ? "index_only" : "trash")
                                                    Qt.callLater(() => StudioController.scanDuplicates(dupModal.scanMode, dupModal.hammingDist))
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    RowLayout {
        Layout.fillWidth: true
        Item { Layout.fillWidth: true }
        MButton { text: "关闭"; compact: true; onClicked: dupModal.closed() }
    }
}
