pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

MModal {
    id: actionModal

    property string actionMode: "createFolder"
    property string targetId: ""
    property var pendingAssetIds: []
    property string initialValue: ""
    property string initialQuery: ""

    readonly property bool isSmartCreate: actionModal.actionMode === "createSmartFolder"
    readonly property bool isStackRename: actionModal.actionMode === "renameStack"
    readonly property var titleMap: ({
        renameFolder: "重命名文件夹",
        renameTag: "重命名标签",
        createSmartFolder: "保存为智能文件夹",
        renameSmartFolder: "重命名智能文件夹",
        createBoard: "新建白板",
        createBoardWithAssets: "新建白板",
        renameBoard: "重命名白板"
    })

    function openCreateBoardWithAssets(ids: var): void {
        actionModal.pendingAssetIds = ids || []
        openAction("createBoardWithAssets", "", "新建白板", "")
    }

    function openAction(mode: string, id: string, initialText: string, queryText: string): void {
        actionModal.actionMode = mode
        actionModal.targetId = id
        actionModal.initialValue = initialText
        actionModal.initialQuery = queryText || ""
        nameInput.text = initialText
        queryInput.text = queryText || ""
        actionModal.open = true
        nameInput.forceInputFocus()
        nameInput.selectAll()
    }

    function submit(): void {
        const val = nameInput.text.trim(), m = actionModal.actionMode, tid = actionModal.targetId
        if (m === "renameStack") {
            if (tid.length === 0) return
            if (val.length === 0 && actionModal.initialValue.length === 0) return
            AiMcpController.renameStack(tid, val)
            actionModal.open = false
            actionModal.closed()
            return
        }
        if (val.length === 0) return
        if (m === "createFolder") OrganizeController.createFolder(tid, val, "", tid.length > 0)
        else if (m === "renameFolder") OrganizeController.renameFolder(tid, val)
        else if (m === "renameTag") OrganizeController.renameTag(tid, val)
        else if (m === "createSmartFolder") {
            const q = queryInput.text.trim()
            if (q.length === 0) return
            SearchController.createSmartFolder(val, q)
        } else if (m === "renameSmartFolder") SearchController.renameSmartFolder(tid, val)
        else if (m === "createBoard") {
            BoardController.createBoard(val, "dots", true)
            if (AppShellController.boardDetached) {
                AppShellController.raiseBoardWindow()
            } else {
                AppShellController.activePage = "board"
            }
        }
        else if (m === "createBoardWithAssets") AssetContextController.createBoardAndSendAssets(val, actionModal.pendingAssetIds)
        else if (m === "renameBoard") BoardController.renameBoard(tid, val)
        actionModal.open = false
        actionModal.closed()
    }

    title: actionModal.isStackRename
        ? (actionModal.initialValue.length > 0 ? "重命名堆叠素材" : "命名堆叠素材")
        : (actionModal.titleMap[actionModal.actionMode] || (actionModal.targetId.length > 0 ? "新建子文件夹" : "新建文件夹"))
    dialogWidth: isSmartCreate ? 420 : 380

    ColumnLayout {
        Layout.fillWidth: true; spacing: 8

        MText { visible: actionModal.isSmartCreate; text: "名称"; color: Theme.textSecondary; fontSize: Theme.fontSizeXs }
        MTextField {
            id: nameInput
            objectName: "folderActionNameInput"
            placeholder: actionModal.isSmartCreate
                ? "例如：高星暖黄海报…"
                : (actionModal.isStackRename ? "输入堆叠素材名称（留空可清除）…" : "输入名称…")
            onAccepted: actionModal.submit()
        }

        MText { visible: actionModal.isSmartCreate; text: "搜索条件（如 A/C=暖黄 W+2000 *+4）"; color: Theme.textSecondary; fontSize: Theme.fontSizeXs }
        MTextField {
            id: queryInput
            visible: actionModal.isSmartCreate
            monospace: true
            fontSize: Theme.fontSizeXs
            placeholder: "输入搜索条件…"
            onAccepted: actionModal.submit()
        }
    }

    RowLayout {
        Layout.fillWidth: true; Layout.topMargin: 4; spacing: 8
        Item { Layout.fillWidth: true }
        MButton { text: "取消"; compact: true; pill: true; variant: "ghost"; onClicked: { actionModal.open = false; actionModal.closed() } }
        MButton {
            objectName: "folderActionSubmitBtn"
            text: actionModal.isStackRename
                ? "保存"
                : (actionModal.actionMode.indexOf("rename") === 0 ? "重命名" : (actionModal.isSmartCreate ? "保存" : "创建"))
            compact: true; pill: true; variant: "primary"
            enabled: actionModal.isStackRename
                ? (nameInput.text.trim().length > 0 || actionModal.initialValue.length > 0)
                : (nameInput.text.trim().length > 0 && (!actionModal.isSmartCreate || queryInput.text.trim().length > 0))
            onClicked: actionModal.submit()
        }
    }
}
