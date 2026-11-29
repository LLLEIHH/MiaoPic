pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

MModal {
    id: confirmModal

    property var pendingAssetIds: []
    signal confirmed()

    function boardNamesText(): string {
        const list = BoardController.reverseRefBoards
        const names = []
        for (let i = 0; i < list.length; ++i) {
            names.push("「" + String(list[i].name) + "」")
        }
        return names.join("、")
    }

    onOpenChanged: {
        if (open && pendingAssetIds && pendingAssetIds.length > 0) {
            BoardController.checkAssetBoardReferences(pendingAssetIds)
        } else if (!open) {
            BoardController.clearReverseRefBoards()
        }
    }

    title: "永久移除回收站素材（二次确认）"
    dialogWidth: 460

    MText {
        Layout.fillWidth: true
        text: "即将永久移除 " + (confirmModal.pendingAssetIds ? confirmModal.pendingAssetIds.length : 0) + " 项回收站素材。此操作不可恢复，请选择处理方式："
        color: Theme.textPrimary
        fontSize: Theme.fontSizeSm
        wrap: true
        maxLines: 0
    }

    // Step 1.6：画廊删除前反向白板引用告警（节点保留并安全降级占位）
    Rectangle {
        visible: BoardController.reverseRefBoards.length > 0
        Layout.fillWidth: true
        implicitHeight: refWarnText.implicitHeight + 14
        radius: Theme.radiusSm
        color: Theme.bgElevated
        border.width: 1
        border.color: Theme.statusBusy

        MText {
            id: refWarnText
            anchors.fill: parent
            anchors.margins: 7
            text: "⚠ 白板反向引用提示：所选素材正被 " + BoardController.reverseRefBoards.length
                + " 张自由白板引用（" + confirmModal.boardNamesText()
                + "）。永久移除后，对应白板节点会保留原位并安全降级为占位符。"
            color: Theme.statusBusy
            fontSize: Theme.fontSizeXs
            wrap: true
            maxLines: 0
        }
    }

    Rectangle {
        Layout.fillWidth: true
        implicitHeight: descCol.implicitHeight + 16
        radius: Theme.radiusSm
        color: Theme.bgElevated
        border.width: 1
        border.color: Theme.borderSubtle

        ColumnLayout {
            id: descCol
            anchors.fill: parent
            anchors.margins: 8
            spacing: 6

            MText {
                Layout.fillWidth: true
                text: "• 仅移出索引 (index_only)：删除数据库元数据与 FTS 索引，磁盘原文件完好保留。"
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
                wrap: true
                maxLines: 0
            }

            MText {
                Layout.fillWidth: true
                text: "• 彻底删除 (permanent)：删除数据库记录并永久删除磁盘原文件（高风险，无法撤销）。"
                color: Theme.statusError
                fontSize: Theme.fontSizeXs
                wrap: true
                maxLines: 0
            }
        }
    }

    RowLayout {
        Layout.fillWidth: true
        Layout.topMargin: 6
        spacing: 8

        MButton {
            text: "取消"
            compact: true
            variant: "ghost"
            onClicked: confirmModal.closed()
        }

        Item { Layout.fillWidth: true }

        MButton {
            text: "仅移出索引"
            compact: true
            onClicked: {
                OrganizeController.removeAssets(confirmModal.pendingAssetIds, "index_only")
                confirmModal.confirmed()
                confirmModal.closed()
            }
        }

        MButton {
            text: "彻底删除原文件"
            compact: true
            variant: "danger"
            onClicked: {
                OrganizeController.removeAssets(confirmModal.pendingAssetIds, "permanent")
                confirmModal.confirmed()
                confirmModal.closed()
            }
        }
    }
}
