// AiDiffPreviewModal.qml — E3: MCP / AI 变更先审后改 Diff 预览与逐项勾选审批弹窗
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

MModal {
    id: diffModal

    title: "AI 变更预览（先审后改）"
    dialogWidth: 780
    open: AiMcpController.diffPreviewOpen

    property var activeProposal: AiMcpController.activeProposal
    property var selectedMap: ({})

    function rebuildSelection(): void {
        const next = {}
        const ops = (diffModal.activeProposal && diffModal.activeProposal.ops) ? diffModal.activeProposal.ops : []
        for (let i = 0; i < ops.length; ++i) {
            const op = ops[i]
            next[Number(op.index)] = op.selected !== false
        }
        diffModal.selectedMap = next
    }

    function selectedIndicesList(): var {
        const res = []
        const ops = (diffModal.activeProposal && diffModal.activeProposal.ops) ? diffModal.activeProposal.ops : []
        for (let i = 0; i < ops.length; ++i) {
            const idx = Number(ops[i].index)
            if (diffModal.selectedMap[idx] === true) res.push(idx)
        }
        return res
    }

    function toggleItem(idx: int): void {
        const next = Object.assign({}, diffModal.selectedMap)
        next[idx] = !Boolean(next[idx])
        diffModal.selectedMap = next
    }

    function setAllSelected(val: bool): void {
        const next = {}
        const ops = (diffModal.activeProposal && diffModal.activeProposal.ops) ? diffModal.activeProposal.ops : []
        for (let i = 0; i < ops.length; ++i) {
            next[Number(ops[i].index)] = val
        }
        diffModal.selectedMap = next
    }

    function formatValueSummary(obj: var): string {
        if (!obj || typeof obj !== "object") return "—"
        const parts = []
        if (Array.isArray(obj.tags)) {
            parts.push("标签: [" + obj.tags.join(", ") + "]")
        }
        if (obj.rating !== undefined && obj.rating !== null) {
            parts.push("星标: " + Number(obj.rating) + "★")
        }
        if (obj.fileName !== undefined) {
            parts.push("文件名: " + String(obj.fileName))
        }
        if (Array.isArray(obj.folderNames)) {
            parts.push("目录: " + (obj.folderNames.length > 0 ? obj.folderNames.join(" / ") : "未分类"))
        }
        if (obj.name !== undefined && obj.parentId !== undefined) {
            parts.push("目录名: " + String(obj.name))
        }
        if (obj.action !== undefined) {
            parts.push("叠放动作: " + String(obj.action))
        }
        if (obj.note !== undefined && String(obj.note).length > 0) {
            const n = String(obj.note)
            parts.push("备注: " + (n.length > 48 ? n.slice(0, 48) + "…" : n))
        }
        return parts.length > 0 ? parts.join(" · ") : JSON.stringify(obj)
    }

    onActiveProposalChanged: rebuildSelection()
    Component.onCompleted: rebuildSelection()
    onClosed: AiMcpController.setDiffPreviewOpen(false)

    // 顶部提案切换条（存在多条待审提案时可切换）
    RowLayout {
        Layout.fillWidth: true
        spacing: 8

        MText {
            text: AiMcpController.pendingProposals.length > 0
                ? ("待审提案 " + AiMcpController.pendingProposals.length + " 项")
                : "暂无待审变更提案"
            color: Theme.textEmphasis
            fontSize: Theme.fontSizeSm
            fontWeight: Theme.weightEmphasis
        }

        Item { Layout.fillWidth: true }

        MButton {
            text: "全选"
            variant: "ghost"
            compact: true
            visible: diffModal.activeProposal && diffModal.activeProposal.id
            onClicked: diffModal.setAllSelected(true)
        }
        MButton {
            text: "全不选"
            variant: "ghost"
            compact: true
            visible: diffModal.activeProposal && diffModal.activeProposal.id
            onClicked: diffModal.setAllSelected(false)
        }
        MButton {
            text: "刷新"
            variant: "ghost"
            compact: true
            onClicked: AiMcpController.refreshProposals("pending")
        }
    }

    // 多提案快速切换芯片条
    Flow {
        Layout.fillWidth: true
        spacing: 6
        visible: AiMcpController.pendingProposals.length > 1
        Repeater {
            model: AiMcpController.pendingProposals
            delegate: MPill {
                id: propPill
                required property var modelData
                label: String(propPill.modelData.title || "提案") + " (" + Number(propPill.modelData.affectedCount || 0) + ")"
                active: diffModal.activeProposal && String(diffModal.activeProposal.id) === String(propPill.modelData.id)
                onClicked: diffModal.activeProposal = propPill.modelData
            }
        }
    }

    // 提案摘要横幅
    Rectangle {
        Layout.fillWidth: true
        visible: Boolean(diffModal.activeProposal && diffModal.activeProposal.id)
        implicitHeight: propHdrCol.implicitHeight + 16
        radius: Theme.radiusSm
        color: Theme.bgSurfaceSubtle
        border.width: 1
        border.color: Theme.borderSubtle

        ColumnLayout {
            id: propHdrCol
            anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 12; rightMargin: 12 }
            spacing: 4

            MText {
                Layout.fillWidth: true
                text: String(diffModal.activeProposal.title || "AI 变更提案")
                color: Theme.textEmphasis
                fontSize: Theme.fontSizeSm
                fontWeight: Theme.weightEmphasis
                elideRight: true
            }
            MText {
                Layout.fillWidth: true
                text: "来源：" + String(diffModal.activeProposal.clientName || diffModal.activeProposal.source || "MCP")
                    + " · " + String(diffModal.activeProposal.summary || "")
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
                wrap: true
            }
        }
    }

    // 空状态占位
    Item {
        Layout.fillWidth: true
        Layout.preferredHeight: 140
        visible: !(diffModal.activeProposal && diffModal.activeProposal.id)

        MText {
            anchors.centerIn: parent
            text: "当前没有等待审批的 AI / MCP 变更提案"
            color: Theme.textMuted
            fontSize: Theme.fontSizeSm
        }
    }

    // 逐项 Before / After Diff 列表
    ListView {
        id: diffList
        visible: Boolean(diffModal.activeProposal && diffModal.activeProposal.id)
        Layout.fillWidth: true
        Layout.preferredHeight: 360
        spacing: 10
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        ScrollBar.vertical: MScrollBar {}
        model: (diffModal.activeProposal && diffModal.activeProposal.ops) ? diffModal.activeProposal.ops : []

        delegate: Rectangle {
            id: opCard
            required property var modelData
            readonly property int opIdx: Number(opCard.modelData.index)
            readonly property bool isChecked: diffModal.selectedMap[opCard.opIdx] === true
            readonly property var warningsList: Array.isArray(opCard.modelData.warnings) ? opCard.modelData.warnings : []

            width: Math.max(0, diffList.width - 10)
            height: opCol.implicitHeight + 24
            radius: Theme.radiusSm
            color: Theme.bgCard
            border.width: 1
            border.color: opCard.isChecked ? Theme.accent : Theme.borderSubtle

            ColumnLayout {
                id: opCol
                anchors { left: parent.left; right: parent.right; top: parent.top; margins: 12 }
                spacing: 8

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8

                    MButton {
                        text: opCard.isChecked ? "已选" : "跳过"
                        compact: true
                        pill: true
                        active: opCard.isChecked
                        onClicked: diffModal.toggleItem(opCard.opIdx)
                    }

                    MPill {
                        label: String(opCard.modelData.opType || "op")
                        interactive: false
                        monospace: true
                        active: false
                    }

                    MText {
                        Layout.fillWidth: true
                        text: String(opCard.modelData.targetLabel || opCard.modelData.targetId || "")
                            + " · " + String(opCard.modelData.summary || "")
                        color: Theme.textEmphasis
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightEmphasis
                        elideRight: true
                    }
                }

                // Before vs After 彩色对比块
                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8

                    Rectangle {
                        Layout.fillWidth: true
                        Layout.preferredWidth: 1
                        implicitHeight: beforeTxt.implicitHeight + 20
                        radius: Theme.radiusXs
                        color: Theme.dangerSoft
                        border.width: 1
                        border.color: Theme.dangerRing

                        MText {
                            id: beforeTxt
                            anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; margins: 10 }
                            text: "变更前：" + diffModal.formatValueSummary(opCard.modelData.before)
                            color: Theme.textSecondary
                            fontSize: Theme.fontSizeXs
                            wrap: true
                        }
                    }

                    Rectangle {
                        Layout.fillWidth: true
                        Layout.preferredWidth: 1
                        implicitHeight: afterTxt.implicitHeight + 20
                        radius: Theme.radiusXs
                        color: Theme.statusOkSoft
                        border.width: 1
                        border.color: Theme.statusOkRing

                        MText {
                            id: afterTxt
                            anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; margins: 10 }
                            text: "变更后：" + diffModal.formatValueSummary(opCard.modelData.after)
                            color: Theme.textEmphasis
                            fontSize: Theme.fontSizeXs
                            wrap: true
                        }
                    }
                }

                // 词表硬拦截或冲突警告
                Repeater {
                    model: opCard.warningsList
                    delegate: RowLayout {
                        id: warnRow
                        required property var modelData
                        Layout.fillWidth: true
                        spacing: 5
                        MIcon { Layout.alignment: Qt.AlignTop; Layout.topMargin: 2; name: "info"; size: 12; color: Theme.statusBusy }
                        MText {
                            Layout.fillWidth: true
                            text: String(warnRow.modelData)
                            color: Theme.statusBusy
                            fontSize: Theme.fontSizeXs
                            wrap: true
                        }
                    }
                }
            }
        }
    }

    // 底部审批操作栏
    RowLayout {
        Layout.fillWidth: true
        spacing: 8
        visible: Boolean(diffModal.activeProposal && diffModal.activeProposal.id)

        MText {
            Layout.fillWidth: true
            text: "已勾选 " + diffModal.selectedIndicesList().length + " 项 · 提交后记录完整审计日志，可随时一键撤销"
            color: Theme.textMuted
            fontSize: Theme.fontSizeXs
        }

        MButton {
            text: "拒绝提案"
            variant: "danger"
            onClicked: {
                const pid = String(diffModal.activeProposal.id || "")
                if (pid.length > 0) AiMcpController.rejectProposal(pid)
            }
        }

        MButton {
            text: "提交选中变更"
            variant: "primary"
            enabled: !LibraryController.readOnly && diffModal.selectedIndicesList().length > 0
            onClicked: {
                const pid = String(diffModal.activeProposal.id || "")
                const picked = diffModal.selectedIndicesList()
                if (pid.length > 0 && picked.length > 0) {
                    AiMcpController.approveProposal(pid, picked)
                }
            }
        }
    }
}
