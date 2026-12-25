// DuplicateStudioModal.qml — MiaoPic v3 全库精确重复（BLAKE3）与视觉相似（pHash）清理工作室
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

MModal {
    id: dupModal

    title: "重复与相似图清理"
    dialogWidth: 780

    property string scanMode: "exact" // "exact" | "similar"
    property int hammingDist: 8

    function rescan(): void { StudioController.scanDuplicates(dupModal.scanMode, dupModal.hammingDist) }
    function removeMode(): string { return "trash" }
    function openStudio(): void { dupModal.open = true; rescan() }

    Component.onCompleted: if (dupModal.open) rescan()
    Component.onDestruction: StudioController.clearDuplicates()
    onOpenChanged: if (!open) StudioController.clearDuplicates()

    // 顶栏：模式切换 + 相似度阈值 + 一键智能清理
    RowLayout {
        Layout.fillWidth: true
        spacing: 8

        MOptionChipsRow {
            spacing: 8
            model: [
                { id: "exact", label: "完全重复" },
                { id: "similar", label: "视觉相似" }
            ]
            currentValue: dupModal.scanMode
            onSelected: (v) => { dupModal.scanMode = String(v); dupModal.rescan() }
        }

        MOptionChipsRow {
            visible: dupModal.scanMode === "similar"
            spacing: 4
            model: [4, 8, 12]
            labelPrefix: "≤"
            currentValue: dupModal.hammingDist
            onSelected: (v) => { dupModal.hammingDist = Number(v); dupModal.rescan() }
        }

        Item { Layout.fillWidth: true }

        MButton {
            text: StudioController.duplicateScanning ? "扫描中…" : "重新扫描"
            compact: true
            pill: true
            enabled: !StudioController.duplicateScanning
            onClicked: dupModal.rescan()
        }
    }

    // 汇总横幅
    Rectangle {
        Layout.fillWidth: true
        implicitHeight: 40
        radius: Theme.radiusSm
        color: Theme.bgSurfaceSubtle
        border.width: 0

        RowLayout {
            anchors { fill: parent; leftMargin: 12; rightMargin: 10 }
            spacing: 10

            Rectangle {
                implicitWidth: 7; implicitHeight: 7; radius: 3.5
                color: StudioController.duplicateScanning ? Theme.statusBusy
                    : (StudioController.duplicateGroupCount > 0 ? Theme.accent : Theme.statusOk)
            }

            MText {
                Layout.fillWidth: true
                text: StudioController.duplicateScanning
                    ? "正在扫描重复素材…"
                    : (StudioController.duplicateGroupCount > 0
                        ? ("发现 " + StudioController.duplicateGroupCount + " 组 · "
                            + StudioController.duplicateRedundantCount + " 项重复 · 可释放 "
                            + StudioController.duplicateReclaimableText)
                        : "未发现重复素材")
                color: StudioController.duplicateGroupCount > 0 ? Theme.textEmphasis : Theme.statusOkText
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightEmphasis
                tabularNums: true
            }

            MButton {
                id: bulkCleanBtn
                property bool armed: false
                visible: StudioController.duplicateRedundantCount > 0 && !LibraryController.readOnly
                text: armed
                    ? ("确认清理 " + StudioController.duplicateRedundantCount + " 项")
                    : ("清理其余 " + StudioController.duplicateRedundantCount + " 项…")
                compact: true; pill: true
                variant: armed ? "danger" : "default"
                Timer {
                    id: dupArmTimer
                    interval: 4500
                    repeat: false
                    onTriggered: bulkCleanBtn.armed = false
                }
                onClicked: {
                    if (!armed) {
                        armed = true
                        dupArmTimer.restart()
                        return
                    }
                    dupArmTimer.stop()
                    armed = false
                    const ids = StudioController.recommendedRedundantIds()
                    if (ids.length > 0) {
                        OrganizeController.removeAssets(ids, dupModal.removeMode())
                        AppShellController.showToast("已清理 " + ids.length + " 项重复素材", "ok")
                        Qt.callLater(dupModal.rescan)
                    }
                }
            }
        }
    }

    // 清晰空态（消除 0 组重复时的 390px 空白区域）
    Rectangle {
        visible: !StudioController.duplicateScanning && StudioController.duplicateGroupCount === 0
        Layout.fillWidth: true
        Layout.preferredHeight: 168
        radius: Theme.radiusCard
        color: Theme.bgSurfaceSubtle
        border.width: 1
        border.color: Theme.borderSubtle

        ColumnLayout {
            anchors.centerIn: parent
            width: parent.width - 32
            spacing: 8

            Rectangle {
                Layout.alignment: Qt.AlignHCenter
                implicitWidth: 40; implicitHeight: 40; radius: 20
                color: Theme.statusOkSoft
                MIcon { anchors.centerIn: parent; name: "check"; size: 18; color: Theme.statusOkText }
            }
            MText {
                Layout.fillWidth: true
                horizontalAlignment: Text.AlignHCenter
                text: "当前素材库中未发现重复文件"
                color: Theme.textPrimary; fontSize: Theme.fontSizeSm; fontWeight: Theme.weightEmphasis
            }
            MText {
                Layout.fillWidth: true
                horizontalAlignment: Text.AlignHCenter
                text: "已按文件哈希与视觉特征核验完毕，可随时重新扫描"
                color: Theme.textMuted; fontSize: Theme.fontSizeXs; wrap: true
            }
        }
    }

    // 分组列表（虚拟化 ListView 仅实例化视口内分组，关闭时自动清空）
    ListView {
        id: groupsList
        visible: StudioController.duplicateGroupCount > 0
        Layout.fillWidth: true
        Layout.preferredHeight: 390
        spacing: 10
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        ScrollBar.vertical: MScrollBar {}
        model: dupModal.open ? StudioController.duplicateGroups : []

        delegate: Rectangle {
            id: grpCard
            required property int index
            required property var modelData

            width: Math.max(0, groupsList.width - 10)
            height: grpCol.implicitHeight + 16
            radius: Theme.radiusCard
            color: Theme.bgCard
            border.width: 1
            border.color: Theme.borderCard

            ColumnLayout {
                id: grpCol
                anchors { left: parent.left; right: parent.right; top: parent.top; margins: 8 }
                spacing: 8

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6
                    MPill { label: "组 #" + (grpCard.index + 1); active: true; interactive: false; tabularNums: true }
                    MText {
                        Layout.fillWidth: true
                        text: (grpCard.modelData.items ? grpCard.modelData.items.length : 0)
                            + " 张 · 可释放 " + String(grpCard.modelData.reclaimableText || "0 B")
                        color: Theme.textSecondary; fontSize: Theme.fontSizeXs; tabularNums: true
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

                            width: 170; height: 162; radius: Theme.radiusSm; clip: true
                            color: Theme.bgInput
                            border.width: itemTile.keep ? 2 : 1
                            border.color: itemTile.keep ? Theme.statusOk : Theme.borderSubtle

                            ColumnLayout {
                                anchors { fill: parent; margins: 6 }
                                spacing: 4

                                Item {
                                    Layout.fillWidth: true
                                    Layout.preferredHeight: 92
                                    Image {
                                        anchors.fill: parent
                                        asynchronous: true; cache: false; smooth: true; mipmap: false
                                        fillMode: Image.PreserveAspectFit
                                        sourceSize: Qt.size(340, 200)
                                        source: {
                                            if (!dupModal.open) return ""
                                            const raw = String(itemTile.modelData.thumbUrl || "")
                                            return raw.length > 0 ? (raw + (raw.indexOf("?") >= 0 ? "&" : "?") + "edge=384&prio=med") : ""
                                        }
                                    }
                                    Rectangle {
                                        visible: itemTile.keep
                                        anchors { top: parent.top; left: parent.left }
                                        width: keepLbl.implicitWidth + 10; height: 20; radius: Theme.radiusXs
                                        color: Theme.statusOk
                                        MText {
                                            id: keepLbl; anchors.centerIn: parent; text: "推荐保留"
                                            color: Theme.textOnStatusOk; fontSize: Theme.fontSize2xs; fontWeight: Theme.weightEmphasis
                                        }
                                    }
                                }

                                MText {
                                    Layout.fillWidth: true
                                    text: String(itemTile.modelData.fileName || "")
                                    color: Theme.textBody; fontSize: Theme.fontSizeXs; elideRight: true
                                }

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: 4
                                    MText {
                                        Layout.fillWidth: true
                                        text: String(itemTile.modelData.dimensions || "—") + " · " + String(itemTile.modelData.fileSizeText || "")
                                        color: Theme.textMuted; fontSize: Theme.fontSize2xs; tabularNums: true; elideRight: true
                                    }
                                    MButton {
                                        visible: !itemTile.keep && !LibraryController.readOnly
                                        text: dupModal.removeMode() === "trash" ? "移入回收站" : "移除索引"; compact: true; variant: "danger"
                                        onClicked: {
                                            OrganizeController.removeAssets([String(itemTile.modelData.id)], dupModal.removeMode())
                                            Qt.callLater(dupModal.rescan)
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
        MButton { text: "关闭"; compact: true; pill: true; onClicked: dupModal.closed() }
    }
}
