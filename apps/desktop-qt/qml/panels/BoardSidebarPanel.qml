pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: boardPanel

    signal requestCreateBoard()
    signal requestRenameBoard(string boardId, string currentName)

    property string editingBoardId: ""

    function cancelInlineRename(): void {
        boardPanel.editingBoardId = ""
    }

    Layout.fillWidth: true
    spacing: 2

    RowLayout {
        Layout.fillWidth: true
        Layout.leftMargin: 8
        Layout.rightMargin: 6
        Layout.preferredHeight: 24
        spacing: 8

        MIcon {
            Layout.preferredWidth: 16
            Layout.preferredHeight: 16
            Layout.minimumWidth: 16
            Layout.alignment: Qt.AlignVCenter
            name: "board"
            size: 16
            color: Theme.textMuted
        }

        MText {
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            Layout.alignment: Qt.AlignVCenter
            text: "自由白板 (" + LibraryController.boards.length + ")"
            color: Theme.textEmphasis
            fontSize: Theme.fontSizeXs
            fontWeight: Theme.weightEmphasis
            elideRight: true
        }

        MIconButton {
            id: createBoardBtn
            objectName: "createBoardPlusBtn"
            visible: !LibraryController.readOnly
            enabled: LibraryController.libraryOpen
            Layout.preferredWidth: 22
            Layout.preferredHeight: 22
            Layout.minimumWidth: 22
            Layout.minimumHeight: 22
            Layout.alignment: Qt.AlignVCenter
            iconText: "+"
            tooltipText: "新建白板"
            buttonSize: 22
            onClicked: boardPanel.requestCreateBoard()
        }
    }

    Repeater {
        model: LibraryController.boards
        delegate: Rectangle {
            id: bRow
            required property var modelData
            readonly property string bid: String(bRow.modelData.id)
            readonly property string bname: String(bRow.modelData.name)
            readonly property string displayName: bRow.bname === "新建情绪板" ? "新建白板" : bRow.bname
            readonly property int ncount: Number(bRow.modelData.nodeCount || 0)
            readonly property bool active: AppShellController.activePage === "board"
                && BoardController.boardId === bRow.bid
            readonly property bool isInlineRenaming: boardPanel.editingBoardId.length > 0
                && boardPanel.editingBoardId === bRow.bid

            Layout.fillWidth: true
            implicitHeight: 30
            radius: Theme.radiusSm
            color: bRow.active ? Theme.bgActive : ((bHover.hovered && !bRow.isInlineRenaming) ? Theme.bgHover : "transparent")

            HoverHandler { id: bHover }

            MouseArea {
                visible: !bRow.isInlineRenaming
                anchors.fill: parent
                cursorShape: Qt.PointingHandCursor
                onClicked: {
                    boardPanel.editingBoardId = ""
                    AppShellController.activePage = "board"
                    BoardController.openBoard(bRow.bid)
                }
            }

            // 左侧圆角矩形图标与上方「自由白板」的「自」严格左对齐（8 + 16 + 8 = 32px，图标内边距 2px -> leftMargin: 30）
            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 30
                anchors.rightMargin: 6
                spacing: 6

                MIcon {
                    Layout.alignment: Qt.AlignVCenter
                    Layout.preferredWidth: 16
                    Layout.preferredHeight: 16
                    name: "board-item"
                    size: 16
                    color: bRow.active ? Theme.accentText : Theme.textSecondary
                }

                MText {
                    visible: !bRow.isInlineRenaming
                    Layout.fillWidth: true
                    Layout.alignment: Qt.AlignVCenter
                    text: bRow.displayName
                    color: bRow.active ? Theme.accentText : Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: bRow.active ? Theme.weightEmphasis : Theme.weightRegular
                    elideRight: true
                }

                Rectangle {
                    id: boardRenameBox
                    visible: bRow.isInlineRenaming
                    Layout.fillWidth: true
                    Layout.alignment: Qt.AlignVCenter
                    implicitHeight: 24
                    radius: Theme.radiusXs
                    color: Theme.bgElevated
                    border.width: 1
                    border.color: Theme.accent
                    property bool omniBarFocusContainer: true

                    TextInput {
                        id: boardRenameInput
                        anchors.fill: parent
                        anchors.leftMargin: 6
                        anchors.rightMargin: 6
                        verticalAlignment: TextInput.AlignVCenter
                        selectByMouse: true
                        color: Theme.textBody
                        selectionColor: Theme.textSelectionBg
                        selectedTextColor: Theme.textSelectionFg
                        font.family: Theme.fontFamily
                        font.pixelSize: Theme.fontSizeMd
                        font.variableAxes: Theme.fontAxesRegular
                        clip: true

                        property bool done: false
                        property bool focusArmed: false

                        function startEditing(): void {
                            boardRenameInput.done = false
                            boardRenameInput.focusArmed = false
                            boardRenameInput.text = bRow.displayName
                            boardRenameFocusTimer.restart()
                        }

                        function commitRename(): void {
                            if (boardRenameInput.done) return
                            boardRenameInput.done = true
                            const nextName = boardRenameInput.text.trim()
                            const targetId = bRow.bid
                            const orig = bRow.bname
                            boardPanel.editingBoardId = ""
                            if (nextName.length > 0 && nextName !== orig) {
                                BoardController.renameBoard(targetId, nextName)
                            }
                        }

                        function cancelRename(): void {
                            if (boardRenameInput.done) return
                            boardRenameInput.done = true
                            boardPanel.editingBoardId = ""
                        }

                        Keys.onReturnPressed: boardRenameInput.commitRename()
                        Keys.onEnterPressed: boardRenameInput.commitRename()
                        Keys.onEscapePressed: boardRenameInput.cancelRename()

                        onActiveFocusChanged: {
                            if (activeFocus) {
                                boardRenameInput.focusArmed = true
                            } else if (boardRenameInput.focusArmed && !boardRenameInput.done && bRow.isInlineRenaming) {
                                boardRenameInput.commitRename()
                            }
                        }
                    }

                    Timer {
                        id: boardRenameFocusTimer
                        interval: 25
                        repeat: false
                        onTriggered: {
                            if (!bRow.isInlineRenaming || boardRenameInput.done) return
                            boardRenameInput.forceActiveFocus()
                            boardRenameInput.selectAll()
                        }
                    }

                    Connections {
                        target: bRow
                        function onIsInlineRenamingChanged(): void {
                            if (bRow.isInlineRenaming) {
                                boardRenameInput.startEditing()
                            }
                        }
                    }
                }

                RowLayout {
                    visible: bHover.hovered && !bRow.isInlineRenaming && !LibraryController.readOnly
                    Layout.alignment: Qt.AlignVCenter
                    spacing: 2

                    MIconButton {
                        iconText: "✎"
                        tooltipText: "重命名白板"
                        buttonSize: 20
                        onClicked: boardPanel.editingBoardId = bRow.bid
                    }

                    MIconButton {
                        iconText: "✕"
                        tooltipText: "删除白板"
                        buttonSize: 20
                        onClicked: BoardController.deleteBoard(bRow.bid)
                    }
                }

                MText {
                    visible: !bRow.isInlineRenaming && (!bHover.hovered || LibraryController.readOnly)
                    Layout.alignment: Qt.AlignVCenter
                    text: String(bRow.ncount)
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightRegular
                }
            }
        }
    }

    MText {
        visible: LibraryController.boards.length === 0
        Layout.leftMargin: 32
        text: "暂无白板（点 + 新建）"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightRegular
        elideRight: true
        Layout.fillWidth: true
    }
}
