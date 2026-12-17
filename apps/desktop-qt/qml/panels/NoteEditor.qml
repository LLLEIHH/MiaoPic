pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: noteRoot

    property string assetId: ""
    property string noteText: ""
    property bool readOnly: false

    property string loadedAssetId: ""
    property bool dirty: false

    function syncFromDetail(): void {
        if (noteRoot.loadedAssetId !== noteRoot.assetId) {
            flushNow()
            noteRoot.loadedAssetId = noteRoot.assetId
            noteEdit.text = noteRoot.noteText
            noteRoot.dirty = false
        } else if (!noteEdit.activeFocus && !noteRoot.dirty && noteEdit.text !== noteRoot.noteText) {
            noteEdit.text = noteRoot.noteText
        }
    }

    function flushNow(): void {
        debounceTimer.stop()
        if (noteRoot.dirty && noteRoot.loadedAssetId.length > 0 && !noteRoot.readOnly) {
            noteRoot.dirty = false
            OrganizeController.updateNote(noteRoot.loadedAssetId, noteEdit.text)
        }
    }

    onAssetIdChanged: syncFromDetail()
    onNoteTextChanged: syncFromDetail()
    Component.onCompleted: syncFromDetail()
    Component.onDestruction: noteRoot.flushNow()

    Layout.fillWidth: true
    Layout.minimumWidth: 0
    spacing: 4

    RowLayout {
        Layout.fillWidth: true
        Layout.minimumWidth: 0

        MText {
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            text: "备注"
            color: Theme.textEmphasis
            fontSize: Theme.fontSizeXs
            fontWeight: Theme.weightEmphasis
            elideRight: true
        }

        MText {
            visible: OrganizeController.noteSaveState.length > 0
            text: OrganizeController.noteSaveState
            color: OrganizeController.noteSaving ? Theme.statusBusy : Theme.statusOk
            fontSize: Theme.fontSizeXs
        }
    }

    // 300ms 防抖自动落盘
    Timer {
        id: debounceTimer
        interval: 300
        repeat: false
        onTriggered: noteRoot.flushNow()
    }

    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: Math.max(66, Math.min(130, noteEdit.contentHeight + 16))
        radius: Theme.radiusSm
        color: noteEdit.activeFocus ? Theme.bgInputFocus : (noteHover.hovered && !noteRoot.readOnly ? Theme.bgInputHover : Theme.bgInput)
        border.width: 1
        border.color: noteEdit.activeFocus ? Theme.accent : (noteHover.hovered && !noteRoot.readOnly ? Theme.borderStrong : Theme.borderSubtle)
        clip: false

        Behavior on color { ColorAnimation { duration: Theme.animMicro } }
        Behavior on border.color { ColorAnimation { duration: Theme.animMicro } }

        HoverHandler { id: noteHover }

        // 聚焦态柔和外环
        Rectangle {
            anchors { fill: parent; margins: -2 }
            z: -1
            radius: Theme.radiusSm + 2
            color: "transparent"
            border.width: 2
            border.color: Theme.accentRing
            opacity: noteEdit.activeFocus ? 0.60 : 0.0
            Behavior on opacity { NumberAnimation { duration: Theme.animFast; easing.type: Easing.OutCubic } }
        }

        TextEdit {
            id: noteEdit
            anchors.fill: parent
            anchors.margins: 8
            clip: true
            readOnly: noteRoot.readOnly || noteRoot.assetId.length === 0
            selectByMouse: true
            wrapMode: TextEdit.WrapAtWordBoundaryOrAnywhere
            color: Theme.textBody
            selectionColor: Theme.textSelectionBg
            selectedTextColor: Theme.textSelectionFg
            font.family: Theme.fontFamily
            font.pixelSize: Theme.fontSizeXs
            font.weight: Theme.weightRegular
            font.hintingPreference: Font.PreferDefaultHinting

            onTextChanged: {
                if (noteEdit.activeFocus && noteRoot.loadedAssetId.length > 0 && !noteRoot.readOnly) {
                    noteRoot.dirty = true
                    debounceTimer.restart()
                }
            }

            onActiveFocusChanged: {
                if (!activeFocus && noteRoot.dirty) {
                    noteRoot.flushNow()
                }
            }

            MText {
                anchors.top: parent.top
                anchors.left: parent.left
                anchors.right: parent.right
                visible: noteEdit.text.length === 0
                text: noteRoot.readOnly ? "只读模式不可编辑" : "输入备注，自动保存..."
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightRegular
                wrap: true
            }
        }
    }
}
