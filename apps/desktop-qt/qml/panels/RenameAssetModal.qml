pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

MModal {
    id: renameModal

    property var pendingAssetIds: []
    property string singleOldName: ""
    readonly property bool isBatch: pendingAssetIds && pendingAssetIds.length > 1

    function openForAssets(ids: var): void {
        if (!ids || ids.length === 0) return
        renameModal.pendingAssetIds = ids
        if (ids.length === 1) {
            const m = LibraryController.assetById(ids[0])
            renameModal.singleOldName = m && m.fileName ? String(m.fileName) : ""
            const dot = renameModal.singleOldName.lastIndexOf(".")
            nameInput.text = dot > 0 ? renameModal.singleOldName.slice(0, dot) : renameModal.singleOldName
        } else {
            renameModal.singleOldName = ""
            nameInput.text = "{name}_{nn}"
        }
        startInput.text = "1"
        renameModal.open = true
        nameInput.forceActiveFocus()
        nameInput.selectAll()
    }

    function previewLine(idx: int): string {
        if (!pendingAssetIds || idx >= pendingAssetIds.length) return ""
        const m = LibraryController.assetById(pendingAssetIds[idx])
        const oldName = m && m.fileName ? String(m.fileName) : ("item_" + idx)
        const dot = oldName.lastIndexOf(".")
        const stem = dot > 0 ? oldName.slice(0, dot) : oldName
        const ext = dot > 0 ? oldName.slice(dot) : ""
        const startN = Math.max(1, parseInt(startInput.text) || 1)
        const n = startN + idx
        const n2 = n < 10 ? ("0" + n) : String(n)
        const n3 = n < 10 ? ("00" + n) : (n < 100 ? ("0" + n) : String(n))
        let pat = nameInput.text.trim()
        if (pat.length === 0) pat = "{name}_{nn}"
        const hasNum = pat.indexOf("{n") >= 0
        let out = pat.replace(/\{nnn\}/g, n3).replace(/\{nn\}/g, n2).replace(/\{n\}/g, String(n)).replace(/\{name\}/g, stem)
        if (!hasNum) out += "_" + n2
        return oldName + "  →  " + out + ext
    }

    function submit(): void {
        const val = nameInput.text.trim()
        if (val.length === 0) return
        if (renameModal.isBatch) {
            AssetContextController.renameBatch(renameModal.pendingAssetIds, val, Math.max(1, parseInt(startInput.text) || 1))
        } else if (renameModal.pendingAssetIds.length === 1) {
            AssetContextController.renameSingle(renameModal.pendingAssetIds[0], val)
        }
        renameModal.open = false
        renameModal.closed()
    }

    title: renameModal.isBatch ? ("批量重命名（" + renameModal.pendingAssetIds.length + " 项）") : "重命名素材"
    dialogWidth: 440

    ColumnLayout {
        Layout.fillWidth: true
        spacing: 8

        MText {
            Layout.fillWidth: true
            text: renameModal.isBatch
                ? "命名模板（支持 {name} 原名、{n} / {nn} / {nnn} 序号，自动保留原后缀）"
                : ("原文件名：" + renameModal.singleOldName + "（留空扩展名则自动保留原后缀）")
            color: Theme.textSecondary
            fontSize: Theme.fontSizeXs
            elideRight: true
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: 8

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
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.fontSizeSm
                    font.hintingPreference: Font.PreferVerticalHinting
                    font.variableAxes: Theme.fontAxesRegular
                    clip: true
                    onAccepted: renameModal.submit()
                }
            }

            Rectangle {
                visible: renameModal.isBatch
                Layout.preferredWidth: 74
                implicitHeight: Theme.controlHeight
                radius: Theme.radiusSm
                color: Theme.bgElevated
                border.width: 1
                border.color: startInput.activeFocus ? Theme.accent : Theme.borderSubtle

                TextInput {
                    id: startInput
                    anchors.fill: parent
                    anchors.leftMargin: 8
                    anchors.rightMargin: 8
                    verticalAlignment: TextInput.AlignVCenter
                    text: "1"
                    color: Theme.textPrimary
                    selectionColor: Theme.textSelectionBg
                    selectedTextColor: Theme.textSelectionFg
                    selectByMouse: true
                    font.family: Theme.monoFamily
                    font.pixelSize: Theme.fontSizeSm
                    font.hintingPreference: Font.PreferVerticalHinting
                    font.variableAxes: Theme.fontAxesRegular
                    validator: IntValidator { bottom: 1; top: 99999 }
                    onAccepted: renameModal.submit()
                }
            }
        }

        Rectangle {
            visible: renameModal.isBatch
            Layout.fillWidth: true
            implicitHeight: prevCol.implicitHeight + 12
            radius: Theme.radiusSm
            color: Theme.bgCanvas
            border.width: 1
            border.color: Theme.borderDivider

            ColumnLayout {
                id: prevCol
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.margins: 6
                spacing: 3

                MText { text: "实时预览（前 3 项）："; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                Repeater {
                    model: Math.min(3, renameModal.pendingAssetIds ? renameModal.pendingAssetIds.length : 0)
                    delegate: MText {
                        id: pl
                        required property int index
                        Layout.fillWidth: true
                        text: renameModal.previewLine(pl.index)
                        color: Theme.textSecondary
                        fontSize: Theme.fontSizeXs
                        elideRight: true
                    }
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.topMargin: 4
            spacing: 8
            Item { Layout.fillWidth: true }
            MButton { text: "取消"; compact: true; variant: "ghost"; onClicked: { renameModal.open = false; renameModal.closed() } }
            MButton { text: "确定重命名"; compact: true; variant: "primary"; enabled: nameInput.text.trim().length > 0; onClicked: renameModal.submit() }
        }
    }
}
