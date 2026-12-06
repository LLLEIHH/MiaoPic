pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

MModal {
    id: sysTrashModal

    property var pendingAssetIds: []
    signal confirmed()

    function boardNamesText(): string {
        const list = BoardController.reverseRefBoards
        const names = []
        for (let i = 0; i < list.length; ++i) names.push("「" + String(list[i].name) + "」")
        return names.join("、")
    }

    onOpenChanged: {
        if (open && pendingAssetIds && pendingAssetIds.length > 0) {
            BoardController.checkAssetBoardReferences(pendingAssetIds)
        } else if (!open) {
            BoardController.clearReverseRefBoards()
        }
    }

    title: "移入系统回收站（危险操作确认）"
    dialogWidth: 460

    MText {
        Layout.fillWidth: true
        text: "即将把选中的 " + (sysTrashModal.pendingAssetIds ? sysTrashModal.pendingAssetIds.length : 0)
            + " 个原文件移入 Windows 系统回收站，并同时移除图库索引。此操作会影响硬盘中的原始文件，确认继续？"
        color: Theme.textPrimary
        fontSize: Theme.fontSizeSm
        wrap: true
        maxLines: 0
    }

    Rectangle {
        visible: BoardController.reverseRefBoards.length > 0
        Layout.fillWidth: true
        implicitHeight: warnTxt.implicitHeight + 14
        radius: Theme.radiusSm
        color: Theme.bgElevated
        border.width: 1
        border.color: Theme.statusBusy

        MText {
            id: warnTxt
            anchors.fill: parent
            anchors.margins: 7
            text: "⚠ 白板反向引用提示：所选素材正被 " + BoardController.reverseRefBoards.length
                + " 张自由白板引用（" + sysTrashModal.boardNamesText() + "）。移入回收站后，对应节点将保留原位并降级为占位符。"
            color: Theme.statusBusy
            fontSize: Theme.fontSizeXs
            wrap: true
            maxLines: 0
        }
    }

    RowLayout {
        Layout.fillWidth: true
        Layout.topMargin: 6
        spacing: 8

        MButton { text: "取消"; compact: true; variant: "ghost"; onClicked: sysTrashModal.closed() }
        Item { Layout.fillWidth: true }
        MButton {
            text: "仅从图库移除索引（保留原文件）"
            compact: true
            onClicked: {
                OrganizeController.removeAssets(sysTrashModal.pendingAssetIds, "index_only")
                sysTrashModal.confirmed()
                sysTrashModal.closed()
            }
        }
        MButton {
            text: "移入系统回收站"
            compact: true
            variant: "danger"
            onClicked: {
                AssetContextController.moveAssetsToSystemTrash(sysTrashModal.pendingAssetIds)
                sysTrashModal.confirmed()
                sysTrashModal.closed()
            }
        }
    }
}
