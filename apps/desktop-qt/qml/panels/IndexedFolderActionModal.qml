// IndexedFolderActionModal.qml — 索引素材库多文件夹归类（副本/引用）与真实路径删除迁移询问弹窗
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

MModal {
    id: actionModal

    property var plan: ({})
    property string selectedTargetFolderId: ""

    readonly property string planKind: plan && plan.kind ? String(plan.kind) : ""
    readonly property bool isDeleteKind: planKind === "delete"
    readonly property bool isImportDupKind: planKind === "import_dup"
    readonly property bool canMoveOption: !isImportDupKind && Boolean(plan && plan.canMove)
    readonly property int uncategorizedCount: plan && plan.uncategorizedCount ? Number(plan.uncategorizedCount) : 0
    readonly property int multiFolderCount: plan && plan.multiFolderCount ? Number(plan.multiFolderCount) : 0
    readonly property bool pureUncategorized: uncategorizedCount > 0 && multiFolderCount === 0
    readonly property string actionType: plan && plan.actionType ? String(plan.actionType) : ""
    readonly property int itemCount: isDeleteKind
        ? (plan && plan.affectedCount ? Number(plan.affectedCount) : 1)
        : (plan && plan.conflictCount ? Number(plan.conflictCount) : 1)
    readonly property string sampleName: plan && plan.sampleFileName ? String(plan.sampleFileName) : "所选素材"
    readonly property string itemPrefix: itemCount > 1
        ? ("「" + sampleName + "」等 " + itemCount + " 项素材")
        : ("「" + sampleName + "」")
    readonly property string targetFolderName: plan && plan.targetFolderName ? String(plan.targetFolderName) : "目标文件夹"
    readonly property string sourceFolderId: plan && plan.sourceFolderId ? String(plan.sourceFolderId) : ""
    readonly property string sourceFolderName: plan && plan.sourceFolderName ? String(plan.sourceFolderName) : "当前文件夹"
    readonly property var candidateFolders: (plan && plan.candidateFolders) ? plan.candidateFolders : []

    readonly property string selectedTargetFolderName: {
        for (let i = 0; i < candidateFolders.length; ++i) {
            if (String(candidateFolders[i].id) === selectedTargetFolderId) return String(candidateFolders[i].name)
        }
        return candidateFolders.length > 0 ? String(candidateFolders[0].name) : ""
    }

    signal selectionCleared()
    signal proceedSystemTrash(var assetIds)

    title: isDeleteKind ? "原图正被其他文件夹引用"
         : (isImportDupKind ? "导入的素材已在库中"
         : (pureUncategorized ? "归入文件夹" : "添加到目标文件夹"))
    dialogWidth: 480

    function openWithPlan(nextPlan: var): void {
        actionModal.plan = nextPlan || ({})
        const cands = (actionModal.plan && actionModal.plan.candidateFolders) ? actionModal.plan.candidateFolders : []
        actionModal.selectedTargetFolderId = cands.length > 0 ? String(cands[0].id) : ""
        actionModal.open = true
    }

    function cancelAndClose(): void {
        if (actionModal.planKind === "import_dup") ImportController.cancelPendingIndexedImport()
        actionModal.open = false
    }

    function commitAssign(strategy: string): void {
        const p = actionModal.plan
        actionModal.open = false
        if (String(p.kind) === "import_dup") ImportController.confirmPendingIndexedImport(strategy)
        else OrganizeController.confirmIndexedAssign(p.assetIds, p.folderIds, strategy)
    }

    onClosed: cancelAndClose()

    component ChoiceOptionCard: Rectangle {
        id: optCard
        property string titleText: ""
        property string descText: ""
        property bool recommended: false
        signal chosen()

        Layout.fillWidth: true; Layout.minimumWidth: 0
        implicitHeight: optCol.implicitHeight + 20
        radius: Theme.radiusSm
        color: optMouse.containsMouse ? (optCard.recommended ? Theme.accentSoft : Theme.bgHover) : Theme.bgInput
        border.width: 1
        border.color: optCard.recommended
            ? (optMouse.containsMouse ? Theme.accent : Theme.accentRing)
            : (optMouse.containsMouse ? Theme.borderStrong : Theme.borderSubtle)

        Behavior on color { ColorAnimation { duration: Theme.animFast } }

        ColumnLayout {
            id: optCol
            anchors { left: parent.left; right: parent.right; top: parent.top; margins: 10 }
            spacing: 4

            RowLayout {
                Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 6
                MText {
                    text: optCard.titleText; color: Theme.textPrimary
                    fontSize: Theme.fontSizeMd; fontWeight: Theme.weightEmphasis
                }
                MPill { visible: optCard.recommended; label: "推荐"; active: true }
                Item { Layout.fillWidth: true }
            }

            MText {
                Layout.fillWidth: true; Layout.minimumWidth: 0
                text: optCard.descText; color: Theme.textMuted; fontSize: Theme.fontSizeXs; wrap: true
            }
        }

        MouseArea {
            id: optMouse
            anchors.fill: parent; hoverEnabled: true; cursorShape: Qt.PointingHandCursor
            onClicked: optCard.chosen()
        }
    }

    // ═════════ 模式 A：归入目标文件夹（3 选 1：移动 / 仅引用 / 复制副本） ═════════
    ColumnLayout {
        visible: !actionModal.isDeleteKind
        Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 10

        MText {
            Layout.fillWidth: true; Layout.minimumWidth: 0
            text: actionModal.isImportDupKind
                ? (actionModal.itemPrefix + "已在索引库其他目录中。导入「"
                    + actionModal.targetFolderName + "」时，请选择文件保存方式：")
                : (actionModal.pureUncategorized
                    ? (actionModal.itemPrefix + "当前位于「未分类」。归入「"
                        + actionModal.targetFolderName + "」时，请选择磁盘文件处理方式：")
                    : (actionModal.itemPrefix + "已在其他文件夹中。归入「"
                        + actionModal.targetFolderName + "」时，请选择文件保存方式："))
            color: Theme.textSecondary; fontSize: Theme.fontSizeSm; wrap: true
        }

        ChoiceOptionCard {
            visible: actionModal.canMoveOption
            recommended: true
            titleText: "移动到目标文件夹"
            descText: "将硬盘上的原文件直接移入「" + actionModal.targetFolderName + "」目录并切换归属（可在偏好设置中设为默认）。"
            onChosen: actionModal.commitAssign("move")
        }

        ChoiceOptionCard {
            recommended: !actionModal.canMoveOption
            titleText: "只保留一份（仅引用）"
            descText: "文件留在原目录，在「" + actionModal.targetFolderName + "」中仅建立引用，不占额外空间。"
            onChosen: actionModal.commitAssign("reference")
        }

        ChoiceOptionCard {
            titleText: "额外复制一份"
            descText: "将文件复制到「" + actionModal.targetFolderName + "」目录，作为独立副本保存。"
            onChosen: actionModal.commitAssign("copy")
        }

        RowLayout {
            Layout.fillWidth: true; Layout.topMargin: 2
            Item { Layout.fillWidth: true }
            MButton { text: "取消"; variant: "ghost"; compact: true; onClicked: actionModal.cancelAndClose() }
        }
    }

    // ═════════ 模式 B：删除/移除真实路径那一张，询问是否迁入其他引用文件夹 ═════════
    ColumnLayout {
        visible: actionModal.isDeleteKind
        Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 10

        MText {
            Layout.fillWidth: true; Layout.minimumWidth: 0
            text: actionModal.itemPrefix + "的原文件在「" + actionModal.sourceFolderName
                + "」中，且正被其他文件夹引用。是否先将文件移至其他文件夹？"
            color: Theme.textSecondary; fontSize: Theme.fontSizeSm; wrap: true
        }

        Rectangle {
            Layout.fillWidth: true; Layout.minimumWidth: 0
            implicitHeight: candCol.implicitHeight + 18
            radius: Theme.radiusSm; color: Theme.bgInput; border.width: 1; border.color: Theme.borderSubtle

            ColumnLayout {
                id: candCol
                anchors { left: parent.left; right: parent.right; top: parent.top; margins: 10 }
                spacing: 6

                MText { text: "移入目标文件夹："; color: Theme.textEmphasis; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis }

                Flow {
                    Layout.fillWidth: true; Layout.minimumWidth: 0; spacing: 6
                    Repeater {
                        model: actionModal.candidateFolders
                        delegate: MButton {
                            id: candBtn
                            required property var modelData
                            text: String(candBtn.modelData.name); compact: true
                            active: actionModal.selectedTargetFolderId === String(candBtn.modelData.id)
                            onClicked: actionModal.selectedTargetFolderId = String(candBtn.modelData.id)
                        }
                    }
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true; Layout.topMargin: 2; spacing: 8

            MButton { text: "取消"; variant: "ghost"; compact: true; onClicked: actionModal.cancelAndClose() }
            Item { Layout.fillWidth: true }

            MButton {
                text: actionModal.actionType === "remove_from_folder" ? "保持原文件，仅移出分组"
                    : (actionModal.actionType === "system_trash" ? "不迁移，直接删除" : "不迁移，直接移除")
                variant: actionModal.actionType === "remove_from_folder" ? "default" : "danger"
                compact: true
                onClicked: {
                    const p = actionModal.plan; const act = actionModal.actionType
                    actionModal.open = false
                    if (act === "remove_from_folder") OrganizeController.forceAssignFolders(p.assetIds, p.folderIds, "remove")
                    else if (act === "system_trash") actionModal.proceedSystemTrash(p.assetIds)
                    else { OrganizeController.removeAssets(p.assetIds, act.length > 0 ? act : "index_only"); actionModal.selectionCleared() }
                }
            }

            MButton {
                text: actionModal.selectedTargetFolderName.length > 0 ? ("移至「" + actionModal.selectedTargetFolderName + "」") : "移至引用文件夹"
                variant: "primary"; compact: true; enabled: actionModal.selectedTargetFolderId.length > 0
                onClicked: {
                    const p = actionModal.plan
                    const targetFid = actionModal.selectedTargetFolderId
                    const detachFid = (p.contextFolderId && String(p.contextFolderId).length > 0) ? String(p.contextFolderId) : actionModal.sourceFolderId
                    actionModal.open = false
                    OrganizeController.confirmIndexedRelocateAndDetach(p.assetIds, targetFid, detachFid)
                    if (actionModal.actionType !== "remove_from_folder") actionModal.selectionCleared()
                }
            }
        }
    }
}
