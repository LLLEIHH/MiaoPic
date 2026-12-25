pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

MConfirmModal {
    id: confirmModal

    property var pendingAssetIds: []
    signal confirmed()

    function boardNamesText(): string {
        return BoardController.reverseRefBoards.map((b) => "「" + String(b.name) + "」").join("、")
    }

    function executeRemove(mode: string): void {
        OrganizeController.removeAssets(confirmModal.pendingAssetIds, mode)
        confirmModal.confirmed()
        confirmModal.closed()
    }

    onOpenChanged: {
        if (open && pendingAssetIds && pendingAssetIds.length > 0) BoardController.checkAssetBoardReferences(pendingAssetIds)
        else if (!open) BoardController.clearReverseRefBoards()
    }
    Component.onDestruction: BoardController.clearReverseRefBoards()

    readonly property bool isNasShared: LibraryController.libraryKind === "nas_shared"

    title: isNasShared ? "移出共享素材库" : "永久移除素材"
    summaryText: isNasShared
        ? ("将从团队共享库移出 " + (confirmModal.pendingAssetIds ? confirmModal.pendingAssetIds.length : 0) + " 项素材，并将原文件移入 NAS 隐藏回收隔离区（.miaopic-sync/.trash/）：")
        : ("将永久移除 " + (confirmModal.pendingAssetIds ? confirmModal.pendingAssetIds.length : 0) + " 项素材，操作不可撤销：")
    cardColor: Theme.dangerSoft
    cardBorderColor: Theme.dangerRing
    bullets: isNasShared
        ? [
            { text: "• 原文件将移至 .miaopic-sync/.trash/ 隔离区，可在「多设备同步」弹窗中清空或手动找回。" }
          ]
        : [
            { text: "• 仅移出索引：仅从素材库移除，保留磁盘原文件。" },
            { text: "• 彻底删除：同时永久删除磁盘原文件，无法恢复。", danger: true }
          ]
    cancelOnLeft: true
    compactButtons: true
    secondaryText: isNasShared ? "" : "仅移出索引"
    confirmText: isNasShared ? "移入 NAS 回收隔离区" : "彻底删除原文件"
    onSecondaryClicked: confirmModal.executeRemove("index_only")
    onPrimaryClicked: confirmModal.executeRemove("permanent")

    // Step 1.6：画廊删除前反向白板引用告警（节点保留并安全降级占位）
    MWarningCard {
        visible: BoardController.reverseRefBoards.length > 0
        cardColor: Theme.statusBusySoft
        cardBorderColor: Theme.statusBusyRing
        cardPadding: 8
        bullets: [{
            text: "已被 " + BoardController.reverseRefBoards.length
                + " 个白板引用（" + confirmModal.boardNamesText()
                + "），移除后对应位置将显示为占位图。",
            tone: "busy"
        }]
    }
}
