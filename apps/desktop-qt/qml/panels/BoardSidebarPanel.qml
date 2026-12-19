pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: boardPanel

    signal requestCreateBoard()
    signal requestOpenBoardDetached(string boardId)
    signal requestOpenBoardEmbedded(string boardId)

    property string editingBoardId: ""
    property Item clipBoundsItem: null

    function cancelInlineRename(): void { boardPanel.editingBoardId = "" }

    function syncBoardDragHover(): void {
        if (!OrganizeController.cardDragActive) return
        if (!boardPanel.visible || OrganizeController.cardDragOverBoardWindow || LibraryController.activeSection === "trash") {
            OrganizeController.setHoveredDropBoard("", "")
            return
        }
        if (boardPanel.clipBoundsItem !== null) {
            const clipPt = boardPanel.clipBoundsItem.mapFromItem(null, OrganizeController.cardDragSceneX, OrganizeController.cardDragSceneY)
            if (clipPt.x < 0 || clipPt.x > boardPanel.clipBoundsItem.width || clipPt.y < 0 || clipPt.y > boardPanel.clipBoundsItem.height) {
                OrganizeController.setHoveredDropBoard("", "")
                return
            }
        }
        const pt = boardPanel.mapFromItem(null, OrganizeController.cardDragSceneX, OrganizeController.cardDragSceneY)
        if (pt.x < 0 || pt.x > boardPanel.width || pt.y < 0 || pt.y > boardPanel.height) {
            OrganizeController.setHoveredDropBoard("", "")
            return
        }
        for (let i = 0; i < boardRepeater.count; ++i) {
            const rowItem = boardRepeater.itemAt(i)
            if (!rowItem || !rowItem.visible) continue
            const localPt = rowItem.mapFromItem(null, OrganizeController.cardDragSceneX, OrganizeController.cardDragSceneY)
            if (localPt.x >= 0 && localPt.x <= rowItem.width && localPt.y >= 0 && localPt.y <= rowItem.height) {
                OrganizeController.setHoveredDropBoard(String(rowItem.bid), String(rowItem.displayName))
                return
            }
        }
        OrganizeController.setHoveredDropBoard("", "")
    }

    Connections {
        target: OrganizeController
        function onCardDragChanged(): void {
            if (OrganizeController.cardDragActive) boardPanel.syncBoardDragHover()
        }
    }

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
        id: boardRepeater
        model: LibraryController.boards
        delegate: Rectangle {
            id: bRow
            required property var modelData
            readonly property string bid: String(bRow.modelData.id)
            readonly property string bname: String(bRow.modelData.name)
            readonly property string displayName: bRow.bname === "新建情绪板" ? "新建白板" : bRow.bname
            readonly property int ncount: Number(bRow.modelData.nodeCount || 0)
            readonly property bool detachedActive: AppShellController.boardDetached && BoardController.boardId === bRow.bid
            readonly property bool active: (AppShellController.activePage === "board" && BoardController.boardId === bRow.bid) || bRow.detachedActive
            readonly property bool isInlineRenaming: boardPanel.editingBoardId.length > 0 && boardPanel.editingBoardId === bRow.bid
            readonly property bool dropHovered: OrganizeController.cardDragActive && OrganizeController.hoveredDropBoardId === bRow.bid

            Layout.fillWidth: true; implicitHeight: 30; radius: Theme.radiusSm
            color: bRow.dropHovered ? Theme.accentSoft : (bRow.active ? Theme.bgActive : ((bHover.hovered && !bRow.isInlineRenaming) ? Theme.bgHover : "transparent"))
            border.width: bRow.dropHovered ? 1.5 : 0
            border.color: Theme.accent

            HoverHandler { id: bHover }

            MouseArea {
                visible: !bRow.isInlineRenaming; anchors.fill: parent; cursorShape: Qt.PointingHandCursor
                acceptedButtons: Qt.LeftButton | Qt.RightButton
                onClicked: (m) => {
                    boardPanel.editingBoardId = ""
                    if (m.button === Qt.RightButton) {
                        boardRowMenu.targetBoardId = bRow.bid
                        boardRowMenu.targetBoardName = bRow.displayName
                        boardRowMenu.popup(bRow, m.x, m.y)
                        return
                    }
                    if (AppShellController.boardDetached) {
                        BoardController.openBoard(bRow.bid)
                        AppShellController.raiseBoardWindow()
                    } else {
                        boardPanel.requestOpenBoardEmbedded(bRow.bid)
                    }
                }
            }

            // 左侧圆角矩形图标与上方「自由白板」的「自」严格左对齐
            RowLayout {
                anchors { fill: parent; leftMargin: 30; rightMargin: 6 }
                spacing: 6

                MIcon { Layout.alignment: Qt.AlignVCenter; Layout.preferredWidth: 16; Layout.preferredHeight: 16; name: "board-item"; size: 16; color: (bRow.active || bRow.dropHovered) ? Theme.accentText : Theme.textSecondary }
                MText {
                    visible: !bRow.isInlineRenaming; Layout.fillWidth: true; Layout.alignment: Qt.AlignVCenter
                    text: bRow.displayName; color: (bRow.active || bRow.dropHovered) ? Theme.accentText : Theme.textBody
                    fontSize: Theme.fontSizeMd; fontWeight: (bRow.active || bRow.dropHovered) ? Theme.weightEmphasis : Theme.weightRegular; elideRight: true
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
                    visible: bHover.hovered && !bRow.isInlineRenaming && !OrganizeController.cardDragActive
                    Layout.alignment: Qt.AlignVCenter; spacing: 2
                    MIconButton {
                        iconName: "external"; iconSize: 13; tooltipText: "独立窗口打开"; buttonSize: 20
                        onClicked: boardPanel.requestOpenBoardDetached(bRow.bid)
                    }
                    MIconButton { visible: !LibraryController.readOnly; iconText: "✎"; tooltipText: "重命名白板"; buttonSize: 20; onClicked: boardPanel.editingBoardId = bRow.bid }
                    MIconButton { visible: !LibraryController.readOnly; iconText: "✕"; tooltipText: "删除白板"; buttonSize: 20; onClicked: BoardController.deleteBoard(bRow.bid) }
                }

                MIcon {
                    visible: bRow.detachedActive && !bRow.isInlineRenaming && (!bHover.hovered || OrganizeController.cardDragActive)
                    Layout.alignment: Qt.AlignVCenter; Layout.preferredWidth: 12; Layout.preferredHeight: 12
                    name: "external"; size: 12; color: Theme.accentText
                }

                MText {
                    visible: !bRow.isInlineRenaming && !bRow.detachedActive && (!bHover.hovered || OrganizeController.cardDragActive)
                    Layout.alignment: Qt.AlignVCenter; text: String(bRow.ncount); color: Theme.textMuted; fontSize: Theme.fontSizeXs
                }
            }
        }
    }

    MContextMenu {
        id: boardRowMenu
        property string targetBoardId: ""
        property string targetBoardName: ""
        implicitWidth: 196

        MContextMenuItem {
            leadingIconName: "board-item"
            text: "在当前窗口打开"
            onTriggered: if (boardRowMenu.targetBoardId.length > 0) boardPanel.requestOpenBoardEmbedded(boardRowMenu.targetBoardId)
        }
        MContextMenuItem {
            leadingIconName: "external"
            text: "独立窗口打开"
            onTriggered: if (boardRowMenu.targetBoardId.length > 0) boardPanel.requestOpenBoardDetached(boardRowMenu.targetBoardId)
        }
        MContextSeparator { visible: !LibraryController.readOnly }
        MContextMenuItem {
            visible: !LibraryController.readOnly
            leadingIconName: "edit"
            text: "重命名"
            onTriggered: if (boardRowMenu.targetBoardId.length > 0) boardPanel.editingBoardId = boardRowMenu.targetBoardId
        }
        MContextMenuItem {
            visible: !LibraryController.readOnly
            danger: true
            leadingIconName: "trash"
            text: "删除白板"
            onTriggered: if (boardRowMenu.targetBoardId.length > 0) BoardController.deleteBoard(boardRowMenu.targetBoardId)
        }
    }

    MText {
        visible: LibraryController.boards.length === 0
        Layout.fillWidth: true; Layout.leftMargin: 32
        text: "暂无白板（点 + 新建）"; color: Theme.textMuted; fontSize: Theme.fontSizeXs; elideRight: true
    }
}
