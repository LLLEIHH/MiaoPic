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

    readonly property bool isNasShared: LibraryController.libraryKind === "nas_shared"

    title: isNasShared ? "移入系统回收站 / NAS 隔离区" : "移入系统回收站"
    summaryText: isNasShared
        ? ("将把选中的 " + (sysTrashModal.pendingAssetIds ? sysTrashModal.pendingAssetIds.length : 0)
            + " 个原文件移入系统回收站（若 SMB/NAS 不支持则自动移入 .miaopic-sync/.trash/ 隔离区），并移出素材库。确认继续？")
        : ("将把选中的 " + (sysTrashModal.pendingAssetIds ? sysTrashModal.pendingAssetIds.length : 0)
            + " 个原文件移入系统回收站，并移出素材库。确认继续？")
    cancelOnLeft: true
    compactButtons: true
    secondaryText: isNasShared ? "" : "仅移出索引（保留文件）"
    confirmText: isNasShared ? "确认移入回收区" : "移入系统回收站"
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
        cardColor: Theme.statusBusySoft
        cardBorderColor: Theme.statusBusyRing
        cardPadding: 8
        bullets: [{
            text: "已被 " + BoardController.reverseRefBoards.length
                + " 个白板引用（" + sysTrashModal.boardNamesText() + "），删除后对应位置将显示为占位图。",
            tone: "busy"
        }]
    }
}
