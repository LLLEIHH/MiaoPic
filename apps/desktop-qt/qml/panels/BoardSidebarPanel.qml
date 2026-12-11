pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: boardPanel

    signal requestCreateBoard()
    signal requestRenameBoard(string boardId, string currentName)

    property string editingBoardId: ""

    function cancelInlineRename(): void { boardPanel.editingBoardId = "" }

    Layout.fillWidth: true
    spacing: 2

    RowLayout {
        Layout.fillWidth: true; Layout.leftMargin: 8; Layout.rightMargin: 6; Layout.preferredHeight: 24
        spacing: 8

        MIcon { Layout.preferredWidth: 16; Layout.preferredHeight: 16; Layout.minimumWidth: 16; Layout.alignment: Qt.AlignVCenter; name: "board"; size: 16; color: Theme.textMuted }
        MText { Layout.fillWidth: true; Layout.minimumWidth: 0; Layout.alignment: Qt.AlignVCenter; text: "自由白板 (" + LibraryController.boards.length + ")"; color: Theme.textEmphasis; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis; elideRight: true }
        MIconButton {
            id: createBoardBtn
            objectName: "createBoardPlusBtn"
            visible: !LibraryController.readOnly; enabled: LibraryController.libraryOpen
            Layout.preferredWidth: 22; Layout.preferredHeight: 22; Layout.minimumWidth: 22; Layout.minimumHeight: 22; Layout.alignment: Qt.AlignVCenter
            iconText: "+"; tooltipText: "新建白板"; buttonSize: 22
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
            readonly property bool active: AppShellController.activePage === "board" && BoardController.boardId === bRow.bid
            readonly property bool isInlineRenaming: boardPanel.editingBoardId.length > 0 && boardPanel.editingBoardId === bRow.bid

            Layout.fillWidth: true; implicitHeight: 30; radius: Theme.radiusSm
            color: bRow.active ? Theme.bgActive : ((bHover.hovered && !bRow.isInlineRenaming) ? Theme.bgHover : "transparent")

            HoverHandler { id: bHover }

            MouseArea {
                visible: !bRow.isInlineRenaming; anchors.fill: parent; cursorShape: Qt.PointingHandCursor
                onClicked: { boardPanel.editingBoardId = ""; AppShellController.activePage = "board"; BoardController.openBoard(bRow.bid) }
            }

            // 左侧圆角矩形图标与上方「自由白板」的「自」严格左对齐
            RowLayout {
                anchors { fill: parent; leftMargin: 30; rightMargin: 6 }
                spacing: 6

                MIcon { Layout.alignment: Qt.AlignVCenter; Layout.preferredWidth: 16; Layout.preferredHeight: 16; name: "board-item"; size: 16; color: bRow.active ? Theme.accentText : Theme.textSecondary }
                MText {
                    visible: !bRow.isInlineRenaming; Layout.fillWidth: true; Layout.alignment: Qt.AlignVCenter
                    text: bRow.displayName; color: bRow.active ? Theme.accentText : Theme.textBody
                    fontSize: Theme.fontSizeMd; fontWeight: bRow.active ? Theme.weightEmphasis : Theme.weightRegular; elideRight: true
                }

                MInlineRenameBox {
                    visible: bRow.isInlineRenaming
                    Layout.fillWidth: true; Layout.alignment: Qt.AlignVCenter
                    activeEditing: bRow.isInlineRenaming
                    initialText: bRow.displayName
                    onCommitted: (nextName) => {
                        const targetId = bRow.bid, orig = bRow.bname
                        boardPanel.editingBoardId = ""
                        if (nextName.length > 0 && nextName !== orig) BoardController.renameBoard(targetId, nextName)
                    }
                    onCancelled: boardPanel.editingBoardId = ""
                }

                RowLayout {
                    visible: bHover.hovered && !bRow.isInlineRenaming && !LibraryController.readOnly
                    Layout.alignment: Qt.AlignVCenter; spacing: 2
                    MIconButton { iconText: "✎"; tooltipText: "重命名白板"; buttonSize: 20; onClicked: boardPanel.editingBoardId = bRow.bid }
                    MIconButton { iconText: "✕"; tooltipText: "删除白板"; buttonSize: 20; onClicked: BoardController.deleteBoard(bRow.bid) }
                }

                MText {
                    visible: !bRow.isInlineRenaming && (!bHover.hovered || LibraryController.readOnly)
                    Layout.alignment: Qt.AlignVCenter; text: String(bRow.ncount); color: Theme.textMuted; fontSize: Theme.fontSizeXs
                }
            }
        }
    }

    MText {
        visible: LibraryController.boards.length === 0
        Layout.fillWidth: true; Layout.leftMargin: 32
        text: "暂无白板（点 + 新建）"; color: Theme.textMuted; fontSize: Theme.fontSizeXs; elideRight: true
    }
}
