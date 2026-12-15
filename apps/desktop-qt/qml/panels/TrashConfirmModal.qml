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

    title: "永久移除素材"
    summaryText: "将永久移除 " + (confirmModal.pendingAssetIds ? confirmModal.pendingAssetIds.length : 0) + " 项素材，操作不可撤销："
    cardColor: Theme.bgElevated
    cardBorderColor: Theme.borderSubtle
    bullets: [
        { text: "• 仅移出索引：仅从素材库移除，保留磁盘原文件。" },
        { text: "• 彻底删除：同时永久删除磁盘原文件，无法恢复。", danger: true }
    ]
    cancelOnLeft: true
    compactButtons: true
    secondaryText: "仅移出索引"
    confirmText: "彻底删除原文件"
    onSecondaryClicked: confirmModal.executeRemove("index_only")
    onPrimaryClicked: confirmModal.executeRemove("permanent")

    // Step 1.6：画廊删除前反向白板引用告警（节点保留并安全降级占位）
    MWarningCard {
        visible: BoardController.reverseRefBoards.length > 0
        cardColor: Theme.bgElevated
        cardBorderColor: Theme.statusBusy
        cardPadding: 7
        bullets: [{
            text: "⚠ 已被 " + BoardController.reverseRefBoards.length
                + " 个白板引用（" + confirmModal.boardNamesText()
                + "），移除后对应位置将显示为占位图。",
            tone: "busy"
        }]
    }
}
