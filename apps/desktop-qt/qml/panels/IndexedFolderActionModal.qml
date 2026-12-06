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
    readonly property string actionType: plan && plan.actionType ? String(plan.actionType) : ""
    readonly property int itemCount: isDeleteKind
        ? (plan && plan.affectedCount ? Number(plan.affectedCount) : 1)
        : (plan && plan.conflictCount ? Number(plan.conflictCount) : 1)
    readonly property string sampleName: plan && plan.sampleFileName ? String(plan.sampleFileName) : "所选素材"
    readonly property string targetFolderName: plan && plan.targetFolderName ? String(plan.targetFolderName) : "目标文件夹"
    readonly property string sourceFolderId: plan && plan.sourceFolderId ? String(plan.sourceFolderId) : ""
    readonly property string sourceFolderName: plan && plan.sourceFolderName ? String(plan.sourceFolderName) : "当前文件夹"
    readonly property var candidateFolders: (plan && plan.candidateFolders) ? plan.candidateFolders : []

    readonly property string selectedTargetFolderName: {
        for (let i = 0; i < candidateFolders.length; ++i) {
            if (String(candidateFolders[i].id) === selectedTargetFolderId) {
                return String(candidateFolders[i].name)
            }
        }
        return candidateFolders.length > 0 ? String(candidateFolders[0].name) : ""
    }

    signal selectionCleared()
    signal proceedSystemTrash(var assetIds)

    title: isDeleteKind ? "原图正被其他文件夹引用" : "添加到多个文件夹"
    dialogWidth: 480

    function openWithPlan(nextPlan: var): void {
        actionModal.plan = nextPlan || ({})
        const cands = (actionModal.plan && actionModal.plan.candidateFolders) ? actionModal.plan.candidateFolders : []
        actionModal.selectedTargetFolderId = cands.length > 0 ? String(cands[0].id) : ""
        actionModal.open = true
    }

    function cancelAndClose(): void {
        if (actionModal.planKind === "import_dup") {
            ImportController.cancelPendingIndexedImport()
        }
        actionModal.open = false
    }

    onClosed: cancelAndClose()

    // ═════════ 模式 A：添加到多个文件夹（副本 vs 引用） ═════════
    ColumnLayout {
        visible: !actionModal.isDeleteKind
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        spacing: 10

        MText {
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            text: (actionModal.itemCount > 1
                ? ("「" + actionModal.sampleName + "」等 " + actionModal.itemCount + " 项素材")
                : ("「" + actionModal.sampleName + "」"))
                + "已存在于其他文件夹中。当前为索引素材库，加入「" + actionModal.targetFolderName
                + "」时，请选择磁盘文件的存放方式："
            color: Theme.textSecondary
            fontSize: Theme.fontSizeSm
            wrap: true
        }

        // 选项 1：只保存一份，其他文件夹引用（推荐）
        Rectangle {
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            implicitHeight: refOptCol.implicitHeight + 20
            radius: Theme.radiusSm
            color: refOptMouse.containsMouse ? Theme.accentSoft : Theme.bgInput
            border.width: 1
            border.color: refOptMouse.containsMouse ? Theme.accent : Theme.accentRing

            Behavior on color { ColorAnimation { duration: Theme.animFast } }

            ColumnLayout {
                id: refOptCol
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.margins: 10
                spacing: 4

                RowLayout {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    spacing: 6

                    MText {
                        text: "只保存一份，其他文件夹引用"
                        color: Theme.textPrimary
                        fontSize: Theme.fontSizeMd
                        fontWeight: Theme.weightEmphasis
                    }
                    MPill { label: "推荐"; active: true }
                    Item { Layout.fillWidth: true }
                }

                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "原图保留在当前真实目录，仅在「" + actionModal.targetFolderName + "」中建立引用，不占用额外磁盘空间。"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    wrap: true
                }
            }

            MouseArea {
                id: refOptMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: {
                    const p = actionModal.plan
                    actionModal.open = false
                    if (String(p.kind) === "import_dup") {
                        ImportController.confirmPendingIndexedImport("reference")
                    } else {
                        OrganizeController.confirmIndexedAssign(p.assetIds, p.folderIds, "reference")
                    }
                }
            }
        }

        // 选项 2：每个文件夹都保存一份
        Rectangle {
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            implicitHeight: copyOptCol.implicitHeight + 20
            radius: Theme.radiusSm
            color: copyOptMouse.containsMouse ? Theme.bgHover : Theme.bgInput
            border.width: 1
            border.color: copyOptMouse.containsMouse ? Theme.borderStrong : Theme.borderSubtle

            Behavior on color { ColorAnimation { duration: Theme.animFast } }

            ColumnLayout {
                id: copyOptCol
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.margins: 10
                spacing: 4

                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "每个文件夹都保存一份"
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightEmphasis
                }

                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "将图片额外复制一份到「" + actionModal.targetFolderName + "」的实际磁盘文件夹中，作为独立文件保存。"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    wrap: true
                }
            }

            MouseArea {
                id: copyOptMouse
                anchors.fill: parent
                hoverEnabled: true
                cursorShape: Qt.PointingHandCursor
                onClicked: {
                    const p = actionModal.plan
                    actionModal.open = false
                    if (String(p.kind) === "import_dup") {
                        ImportController.confirmPendingIndexedImport("copy")
                    } else {
                        OrganizeController.confirmIndexedAssign(p.assetIds, p.folderIds, "copy")
                    }
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.topMargin: 2

            Item { Layout.fillWidth: true }

            MButton {
                text: "取消"
                variant: "ghost"
                compact: true
                onClicked: actionModal.cancelAndClose()
            }
        }
    }

    // ═════════ 模式 B：删除/移除真实路径那一张，询问是否迁入其他引用文件夹 ═════════
    ColumnLayout {
        visible: actionModal.isDeleteKind
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        spacing: 10

        MText {
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            text: (actionModal.itemCount > 1
                ? ("「" + actionModal.sampleName + "」等 " + actionModal.itemCount + " 项素材")
                : ("「" + actionModal.sampleName + "」"))
                + "的真实原图当前存放在「" + actionModal.sourceFolderName
                + "」目录中，且仍被其他文件夹引用。是否将原图移至其他引用文件夹，以免引用失效？"
            color: Theme.textSecondary
            fontSize: Theme.fontSizeSm
            wrap: true
        }

        // 引用文件夹选择区
        Rectangle {
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            implicitHeight: candCol.implicitHeight + 18
            radius: Theme.radiusSm
            color: Theme.bgInput
            border.width: 1
            border.color: Theme.borderSubtle

            ColumnLayout {
                id: candCol
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.margins: 10
                spacing: 6

                MText {
                    text: "选择要迁入的引用文件夹："
                    color: Theme.textEmphasis
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightEmphasis
                }

                Flow {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    spacing: 6

                    Repeater {
                        model: actionModal.candidateFolders
                        delegate: MButton {
                            id: candBtn
                            required property var modelData
                            text: String(candBtn.modelData.name)
                            compact: true
                            active: actionModal.selectedTargetFolderId === String(candBtn.modelData.id)
                            onClicked: actionModal.selectedTargetFolderId = String(candBtn.modelData.id)
                        }
                    }
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.topMargin: 2
            spacing: 8

            MButton {
                text: "取消"
                variant: "ghost"
                compact: true
                onClicked: actionModal.cancelAndClose()
            }

            Item { Layout.fillWidth: true }

            MButton {
                text: {
                    if (actionModal.actionType === "remove_from_folder") return "保持原文件，仅移出分组"
                    if (actionModal.actionType === "system_trash") return "不迁移，直接删除"
                    return "不迁移，直接移除"
                }
                variant: actionModal.actionType === "remove_from_folder" ? "default" : "danger"
                compact: true
                onClicked: {
                    const p = actionModal.plan
                    const act = actionModal.actionType
                    actionModal.open = false
                    if (act === "remove_from_folder") {
                        OrganizeController.forceAssignFolders(p.assetIds, p.folderIds, "remove")
                    } else if (act === "system_trash") {
                        actionModal.proceedSystemTrash(p.assetIds)
                    } else {
                        OrganizeController.removeAssets(p.assetIds, act.length > 0 ? act : "index_only")
                        actionModal.selectionCleared()
                    }
                }
            }

            MButton {
                text: actionModal.selectedTargetFolderName.length > 0
                    ? ("移至「" + actionModal.selectedTargetFolderName + "」")
                    : "移至引用文件夹"
                variant: "primary"
                compact: true
                enabled: actionModal.selectedTargetFolderId.length > 0
                onClicked: {
                    const p = actionModal.plan
                    const targetFid = actionModal.selectedTargetFolderId
                    const detachFid = p.contextFolderId && String(p.contextFolderId).length > 0
                        ? String(p.contextFolderId)
                        : actionModal.sourceFolderId
                    actionModal.open = false
                    OrganizeController.confirmIndexedRelocateAndDetach(p.assetIds, targetFid, detachFid)
                    if (actionModal.actionType !== "remove_from_folder") {
                        actionModal.selectionCleared()
                    }
                }
            }
        }
    }
}
