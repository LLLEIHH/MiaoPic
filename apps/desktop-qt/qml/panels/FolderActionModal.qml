pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

MModal {
    id: actionModal

    // "createFolder" | "renameFolder" | "renameTag" | "createSmartFolder" | "renameSmartFolder"
    property string actionMode: "createFolder"
    property string targetId: ""
    property var pendingAssetIds: []
    property string initialValue: ""
    property string initialQuery: ""

    readonly property bool isSmartCreate: actionModal.actionMode === "createSmartFolder"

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
        nameInput.forceActiveFocus()
        nameInput.selectAll()
    }

    function submit(): void {
        const val = nameInput.text.trim()
        if (val.length === 0) return
        if (actionModal.actionMode === "createFolder") {
            OrganizeController.createFolder(actionModal.targetId, val)
        } else if (actionModal.actionMode === "renameFolder") {
            OrganizeController.renameFolder(actionModal.targetId, val)
        } else if (actionModal.actionMode === "renameTag") {
            OrganizeController.renameTag(actionModal.targetId, val)
        } else if (actionModal.actionMode === "createSmartFolder") {
            const q = queryInput.text.trim()
            if (q.length === 0) return
            SearchController.createSmartFolder(val, q)
        } else if (actionModal.actionMode === "renameSmartFolder") {
            SearchController.renameSmartFolder(actionModal.targetId, val)
        } else if (actionModal.actionMode === "createBoard") {
            AppShellController.activePage = "board"
            BoardController.createBoard(val, "dots", true)
        } else if (actionModal.actionMode === "createBoardWithAssets") {
            AssetContextController.createBoardAndSendAssets(val, actionModal.pendingAssetIds)
        } else if (actionModal.actionMode === "renameBoard") {
            BoardController.renameBoard(actionModal.targetId, val)
        }
        actionModal.open = false
        actionModal.closed()
    }

    title: {
        if (actionMode === "renameFolder") return "重命名文件夹"
        if (actionMode === "renameTag") return "重命名标签"
        if (actionMode === "createSmartFolder") return "保存为智能文件夹"
        if (actionMode === "renameSmartFolder") return "重命名智能文件夹"
        if (actionMode === "createBoard" || actionMode === "createBoardWithAssets") return "新建白板"
        if (actionMode === "renameBoard") return "重命名自由白板"
        return targetId.length > 0 ? "新建子文件夹" : "新建文件夹"
    }
    dialogWidth: isSmartCreate ? 420 : 380

    ColumnLayout {
        Layout.fillWidth: true
        spacing: 8

        MText {
            visible: actionModal.isSmartCreate
            text: "名称"
            color: Theme.textSecondary
            fontSize: Theme.fontSizeXs
        }

        Rectangle {
            Layout.fillWidth: true
            implicitHeight: Theme.controlHeight
            radius: Theme.radiusSm
            color: Theme.bgElevated
            border.width: 1
            border.color: nameInput.activeFocus ? Theme.accent : Theme.borderSubtle

            TextInput {
                id: nameInput
                anchors.fill: parent
                anchors.leftMargin: 8
                anchors.rightMargin: 8
                verticalAlignment: TextInput.AlignVCenter
                color: Theme.textPrimary
                selectionColor: Theme.textSelectionBg
                selectedTextColor: Theme.textSelectionFg
                selectByMouse: true
                font.family: Theme.fontFamily
                font.pixelSize: Theme.fontSizeSm
                font.hintingPreference: Font.PreferVerticalHinting
                font.variableAxes: Theme.fontAxesRegular
                clip: true
                onAccepted: actionModal.submit()

                MText {
                    anchors.verticalCenter: parent.verticalCenter
                    visible: nameInput.text.length === 0
                    text: actionModal.isSmartCreate ? "例如：高星暖黄海报..." : "输入名称..."
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeSm
                }
            }
        }

        MText {
            visible: actionModal.isSmartCreate
            text: "检索指令（Omni-Bar 语法，如 A/C=暖黄 W+2000 *+4）"
            color: Theme.textSecondary
            fontSize: Theme.fontSizeXs
        }

        Rectangle {
            visible: actionModal.isSmartCreate
            Layout.fillWidth: true
            implicitHeight: Theme.controlHeight
            radius: Theme.radiusSm
            color: Theme.bgElevated
            border.width: 1
            border.color: queryInput.activeFocus ? Theme.accent : Theme.borderSubtle

            TextInput {
                id: queryInput
                anchors.fill: parent
                anchors.leftMargin: 8
                anchors.rightMargin: 8
                verticalAlignment: TextInput.AlignVCenter
                color: Theme.textPrimary
                selectionColor: Theme.textSelectionBg
                selectedTextColor: Theme.textSelectionFg
                selectByMouse: true
                font.family: Theme.monoFamily
                font.pixelSize: Theme.fontSizeXs
                font.hintingPreference: Font.PreferVerticalHinting
                font.variableAxes: Theme.fontAxesRegular
                clip: true
                onAccepted: actionModal.submit()

                MText {
                    anchors.verticalCenter: parent.verticalCenter
                    visible: queryInput.text.length === 0
                    text: "输入指令规则..."
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                }
            }
        }
    }

    RowLayout {
        Layout.fillWidth: true
        Layout.topMargin: 4
        spacing: 8

        Item { Layout.fillWidth: true }

        MButton {
            text: "取消"
            compact: true
            variant: "ghost"
            onClicked: {
                actionModal.open = false
                actionModal.closed()
            }
        }

        MButton {
            text: "确定"
            compact: true
            variant: "primary"
            enabled: nameInput.text.trim().length > 0
                && (!actionModal.isSmartCreate || queryInput.text.trim().length > 0)
            onClicked: actionModal.submit()
        }
    }
}
