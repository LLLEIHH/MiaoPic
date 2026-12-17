// MInlineRenameBox.qml — 通用侧栏行内重命名输入框（防 Esc 取消时失焦误提交）
pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

Rectangle {
    id: boxRoot

    property bool activeEditing: false
    property string initialText: ""
    property bool omniBarFocusContainer: true

    signal committed(string newText)
    signal cancelled()

    property bool done: false
    property bool focusArmed: false

    function startEditing(): void {
        boxRoot.done = false
        boxRoot.focusArmed = false
        renameInput.text = boxRoot.initialText
        focusTimer.restart()
    }

    function commit(): void {
        if (boxRoot.done) return
        boxRoot.done = true
        boxRoot.committed(renameInput.text.trim())
    }

    function cancel(): void {
        if (boxRoot.done) return
        boxRoot.done = true
        boxRoot.cancelled()
    }

    onActiveEditingChanged: {
        if (boxRoot.activeEditing) boxRoot.startEditing()
    }

    implicitHeight: 24
    radius: Theme.radiusXs
    color: Theme.bgElevated
    border.width: 1
    border.color: Theme.accent

    TextInput {
        id: renameInput
        anchors { fill: parent; leftMargin: 6; rightMargin: 6 }
        verticalAlignment: TextInput.AlignVCenter
        selectByMouse: true
        color: Theme.textBody
        selectionColor: Theme.textSelectionBg
        selectedTextColor: Theme.textSelectionFg
        font.family: Theme.fontFamily
        font.pixelSize: Theme.fontSizeMd
        font.weight: Theme.weightRegular
        font.hintingPreference: Font.PreferDefaultHinting
        clip: true

        Keys.onReturnPressed: boxRoot.commit()
        Keys.onEnterPressed: boxRoot.commit()
        Keys.onEscapePressed: boxRoot.cancel()

        onActiveFocusChanged: {
            if (activeFocus) {
                boxRoot.focusArmed = true
            } else if (boxRoot.focusArmed && !boxRoot.done && boxRoot.activeEditing) {
                boxRoot.commit()
            }
        }
    }

    Timer {
        id: focusTimer
        interval: 25
        repeat: false
        onTriggered: {
            if (!boxRoot.activeEditing || boxRoot.done) return
            renameInput.forceActiveFocus()
            renameInput.selectAll()
        }
    }
}
