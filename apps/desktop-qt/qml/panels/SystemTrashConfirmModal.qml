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

    title: "移入系统回收站"
    summaryText: "将把选中的 " + (sysTrashModal.pendingAssetIds ? sysTrashModal.pendingAssetIds.length : 0)
        + " 个原文件移入系统回收站，并移出素材库。确认继续？"
    cancelOnLeft: true
    compactButtons: true
    secondaryText: "仅移出索引（保留文件）"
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
            text: "⚠ 已被 " + BoardController.reverseRefBoards.length
                + " 个白板引用（" + sysTrashModal.boardNamesText() + "），删除后对应位置将显示为占位图。",
            tone: "busy"
        }]
    }
}
