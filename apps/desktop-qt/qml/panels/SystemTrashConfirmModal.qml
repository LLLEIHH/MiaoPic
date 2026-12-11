pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

MConfirmModal {
    id: sysTrashModal

    property var pendingAssetIds: []
    signal confirmed()

    function boardNamesText(): string {
        return BoardController.reverseRefBoards.map((b) => "「" + String(b.name) + "」").join("、")
    }

    onOpenChanged: {
        if (open && pendingAssetIds && pendingAssetIds.length > 0) BoardController.checkAssetBoardReferences(pendingAssetIds)
        else if (!open) BoardController.clearReverseRefBoards()
    }
    Component.onDestruction: BoardController.clearReverseRefBoards()

    title: "移入系统回收站（危险操作确认）"
    summaryText: "即将把选中的 " + (sysTrashModal.pendingAssetIds ? sysTrashModal.pendingAssetIds.length : 0)
        + " 个原文件移入 Windows 系统回收站，并同时移除图库索引。此操作会影响硬盘中的原始文件，确认继续？"
    cancelOnLeft: true
    compactButtons: true
    secondaryText: "仅从图库移除索引（保留原文件）"
    confirmText: "移入系统回收站"
    onSecondaryClicked: {
        OrganizeController.removeAssets(sysTrashModal.pendingAssetIds, "index_only")
        sysTrashModal.confirmed()
        sysTrashModal.closed()
    }
    onPrimaryClicked: {
        AssetContextController.moveAssetsToSystemTrash(sysTrashModal.pendingAssetIds)
        sysTrashModal.confirmed()
        sysTrashModal.closed()
    }

    MWarningCard {
        visible: BoardController.reverseRefBoards.length > 0
        cardColor: Theme.bgElevated
        cardBorderColor: Theme.statusBusy
        cardPadding: 7
        bullets: [{
            text: "⚠ 白板反向引用提示：所选素材正被 " + BoardController.reverseRefBoards.length
                + " 张自由白板引用（" + sysTrashModal.boardNamesText() + "）。移入回收站后，对应节点将保留原位并降级为占位符。",
            tone: "busy"
        }]
    }
}
