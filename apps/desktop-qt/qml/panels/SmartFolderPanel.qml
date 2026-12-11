pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: sfPanel

    signal requestCreateSmartFolder(string initialQuery)
    signal requestRenameSmartFolder(string id, string currentName)

    property string editingSmartId: ""

    function cancelInlineRename(): void { sfPanel.editingSmartId = "" }

    Layout.fillWidth: true
    spacing: 2

    RowLayout {
        Layout.fillWidth: true; Layout.leftMargin: 8; Layout.rightMargin: 6; Layout.preferredHeight: 24
        spacing: 4

        MText { Layout.fillWidth: true; Layout.minimumWidth: 0; Layout.alignment: Qt.AlignVCenter; text: "智能集合 (" + LibraryController.smartFolders.length + ")"; color: Theme.textEmphasis; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis; elideRight: true }
        MIconButton {
            id: createSmartFolderBtn
            objectName: "createSmartFolderPlusBtn"
            visible: !LibraryController.readOnly; enabled: LibraryController.libraryOpen
            Layout.preferredWidth: 22; Layout.preferredHeight: 22; Layout.minimumWidth: 22; Layout.minimumHeight: 22; Layout.alignment: Qt.AlignVCenter
            iconText: "+"; tooltipText: "新建智能文件夹"; buttonSize: 22
            onClicked: sfPanel.requestCreateSmartFolder(LibraryController.activeSearchQuery)
        }
    }

    Repeater {
        model: LibraryController.smartFolders
        delegate: Rectangle {
            id: sfRow
            required property var modelData
            readonly property string sfId: String(sfRow.modelData.id)
            readonly property string sfName: String(sfRow.modelData.name)
            readonly property int sfCount: Number(sfRow.modelData.assetCount || 0)
            readonly property bool active: AppShellController.activePage === "gallery"
                && LibraryController.activeSection === "smart" && LibraryController.activeSmartFolderId === sfRow.sfId
            readonly property bool isInlineRenaming: sfPanel.editingSmartId.length > 0 && sfPanel.editingSmartId === sfRow.sfId

            Layout.fillWidth: true; implicitHeight: 30; radius: Theme.radiusSm
            color: sfRow.active ? Theme.bgActive : ((sfHover.hovered && !sfRow.isInlineRenaming) ? Theme.bgHover : "transparent")

            HoverHandler { id: sfHover }

            MouseArea {
                visible: !sfRow.isInlineRenaming; anchors.fill: parent; cursorShape: Qt.PointingHandCursor
                onClicked: { sfPanel.editingSmartId = ""; AppShellController.activePage = "gallery"; LibraryController.selectSmartFolder(sfRow.sfId) }
            }

            RowLayout {
                anchors { fill: parent; leftMargin: 8; rightMargin: 6 }
                spacing: 7

                MIcon { Layout.alignment: Qt.AlignVCenter; Layout.preferredWidth: 16; Layout.preferredHeight: 16; name: "smart"; size: 16; color: sfRow.active ? Theme.accent : Theme.textSecondary }
                MText {
                    visible: !sfRow.isInlineRenaming; Layout.fillWidth: true; Layout.alignment: Qt.AlignVCenter
                    text: sfRow.sfName; color: sfRow.active ? Theme.textPrimary : Theme.textBody
                    fontSize: Theme.fontSizeMd; fontWeight: sfRow.active ? Theme.weightEmphasis : Theme.weightRegular; elideRight: true
                }

                MInlineRenameBox {
                    visible: sfRow.isInlineRenaming
                    Layout.fillWidth: true; Layout.alignment: Qt.AlignVCenter
                    activeEditing: sfRow.isInlineRenaming
                    initialText: sfRow.sfName
                    onCommitted: (nextName) => {
                        const targetId = sfRow.sfId, orig = sfRow.sfName
                        sfPanel.editingSmartId = ""
                        if (nextName.length > 0 && nextName !== orig) SearchController.renameSmartFolder(targetId, nextName)
                    }
                    onCancelled: sfPanel.editingSmartId = ""
                }

                RowLayout {
                    visible: sfHover.hovered && !sfRow.isInlineRenaming && !LibraryController.readOnly
                    Layout.alignment: Qt.AlignVCenter; spacing: 2
                    MIconButton { iconText: "✎"; tooltipText: "重命名智能文件夹"; buttonSize: 20; onClicked: sfPanel.editingSmartId = sfRow.sfId }
                    MIconButton { iconText: "✕"; tooltipText: "删除智能文件夹"; buttonSize: 20; onClicked: SearchController.deleteSmartFolder(sfRow.sfId) }
                }

                MText {
                    visible: !sfRow.isInlineRenaming && (!sfHover.hovered || LibraryController.readOnly)
                    Layout.alignment: Qt.AlignVCenter; text: String(sfRow.sfCount); color: Theme.textMuted; fontSize: Theme.fontSizeXs
                }
            }
        }
    }

    MText {
        visible: LibraryController.smartFolders.length === 0
        Layout.fillWidth: true; Layout.leftMargin: 8
        text: "暂无智能文件夹（可在指令栏一键保存）"; color: Theme.textMuted; fontSize: Theme.fontSizeXs; elideRight: true
    }
}
