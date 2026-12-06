pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: editorRoot

    property string assetId: ""
    property var tags: []
    property bool readOnly: false

    function commitInput(): void {
        const raw = tagInput.text.trim()
        if (raw.length === 0 || editorRoot.assetId.length === 0) {
            return
        }
        const parts = raw.split(/[,，]/).map((s) => s.trim()).filter((s) => s.length > 0)
        if (parts.length > 0) {
            OrganizeController.addTags([editorRoot.assetId], parts)
        }
        tagInput.text = ""
    }

    function suggestions(): var {
        const q = tagInput.text.trim().toLowerCase()
        if (q.length === 0) return []
        const all = LibraryController.tags
        const existing = {}
        for (let i = 0; i < editorRoot.tags.length; ++i) {
            existing[String(editorRoot.tags[i].name).toLowerCase()] = true
        }
        const out = []
        for (let j = 0; j < all.length && out.length < 5; ++j) {
            const name = String(all[j].name)
            const lower = name.toLowerCase()
            if (!existing[lower] && lower.indexOf(q) >= 0) {
                out.push(name)
            }
        }
        return out
    }

    Layout.fillWidth: true
    Layout.minimumWidth: 0
    spacing: 6

    MText {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        text: "标签（大小写不敏感复用）"
        color: Theme.textEmphasis
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightEmphasis
        elideRight: true
    }

    Flow {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        spacing: 4
        visible: editorRoot.tags && editorRoot.tags.length > 0

        Repeater {
            model: editorRoot.tags
            delegate: Rectangle {
                id: tagChip
                required property var modelData
                width: Math.min(tagChipRow.implicitWidth + 14, Math.max(48, editorRoot.width))
                height: 22
                radius: Theme.radiusXs
                color: Theme.bgElevated
                border.width: 1
                border.color: Theme.borderSubtle
                clip: true

                RowLayout {
                    id: tagChipRow
                    anchors.verticalCenter: parent.verticalCenter
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.leftMargin: 7
                    anchors.rightMargin: 7
                    spacing: 4

                    MText {
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        text: tagChip.modelData.name
                        color: Theme.textBody
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightRegular
                        elideRight: true
                    }

                    Text {
                        visible: !editorRoot.readOnly
                        text: "×"
                        color: rmArea.containsMouse ? Theme.statusError : Theme.textMuted
                        font.pixelSize: Theme.fontSizeXs

                        MouseArea {
                            id: rmArea
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: OrganizeController.removeTags([editorRoot.assetId], [tagChip.modelData.name])
                        }
                    }
                }
            }
        }
    }

    // 原生 TextInput（确保 Windows 中文 IME 组合态完整可用）
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: 26
        radius: Theme.radiusSm
        color: tagInput.activeFocus ? Theme.bgInputFocus : Theme.bgInput
        border.width: 1
        border.color: tagInput.activeFocus ? Theme.accent : Theme.borderSubtle
        visible: !editorRoot.readOnly && editorRoot.assetId.length > 0

        TextInput {
            id: tagInput
            anchors.fill: parent
            anchors.leftMargin: 8
            anchors.rightMargin: 8
            verticalAlignment: TextInput.AlignVCenter
            selectByMouse: true
            color: Theme.textBody
            selectionColor: Theme.textSelectionBg
            selectedTextColor: Theme.textSelectionFg
            font.family: Theme.fontFamily
            font.pixelSize: Theme.fontSizeXs
            font.variableAxes: Theme.fontAxesRegular
            clip: true
            onAccepted: editorRoot.commitInput()

            MText {
                anchors.verticalCenter: parent.verticalCenter
                anchors.left: parent.left
                anchors.right: parent.right
                visible: tagInput.text.length === 0
                text: "输入标签后按 Enter 添加..."
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
                elideRight: true
            }
        }
    }

    // 复用提示（点击直接复用已有标签）
    Flow {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        spacing: 4
        visible: !editorRoot.readOnly && editorRoot.suggestions().length > 0

        Repeater {
            model: editorRoot.suggestions()
            delegate: MButton {
                id: sugBtn
                required property string modelData
                text: "+ " + sugBtn.modelData
                compact: true
                variant: "ghost"
                onClicked: {
                    OrganizeController.addTags([editorRoot.assetId], [sugBtn.modelData])
                    tagInput.text = ""
                }
            }
        }
    }
}
