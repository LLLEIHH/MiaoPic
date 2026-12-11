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

    title: "永久移除回收站素材（二次确认）"
    summaryText: "即将永久移除 " + (confirmModal.pendingAssetIds ? confirmModal.pendingAssetIds.length : 0) + " 项回收站素材。此操作不可恢复，请选择处理方式："
    cardColor: Theme.bgElevated
    cardBorderColor: Theme.borderSubtle
    bullets: [
        { text: "• 仅移出索引 (index_only)：删除数据库元数据与 FTS 索引，磁盘原文件完好保留。" },
        { text: "• 彻底删除 (permanent)：删除数据库记录并永久删除磁盘原文件（高风险，无法撤销）。", danger: true }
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
            text: "⚠ 白板反向引用提示：所选素材正被 " + BoardController.reverseRefBoards.length
                + " 张自由白板引用（" + confirmModal.boardNamesText()
                + "）。永久移除后，对应白板节点会保留原位并安全降级为占位符。",
            tone: "busy"
        }]
    }
}
