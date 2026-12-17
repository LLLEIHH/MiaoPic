pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: foldersRoot

    property string assetId: ""
    property var folders: []
    property bool readOnly: false
    property Item inspectorItem: null

    function currentFolderIds(): var {
        const out = []
        if (foldersRoot.folders && foldersRoot.folders.length > 0) {
            for (let i = 0; i < foldersRoot.folders.length; ++i) {
                const item = foldersRoot.folders[i]
                if (item && item.id) out.push(String(item.id))
            }
        }
        return out
    }

    function togglePicker(): void {
        if (foldersRoot.readOnly || foldersRoot.assetId.length === 0) return
        if (folderPicker.visible) {
            folderPicker.close()
            return
        }
        if (Date.now() - folderPicker.lastClosedMs < 200) return
        folderPicker.openNear(addFolderBtn, foldersRoot.inspectorItem, foldersRoot.currentFolderIds())
    }

    function applyFolderSelection(selectedIds: var, addedIds: var, removedIds: var): void {
        if (foldersRoot.readOnly || foldersRoot.assetId.length === 0) return
        const hasAdd = addedIds && addedIds.length > 0
        const hasRemove = removedIds && removedIds.length > 0
        if (!hasAdd && !hasRemove) return

        const assets = [foldersRoot.assetId]
        if (hasAdd && !hasRemove) {
            OrganizeController.assignFolders(assets, addedIds, "add")
            if (addedIds.length === 1) LibraryController.recordRecentFolder(String(addedIds[0]))
        } else if (hasRemove && !hasAdd) {
            OrganizeController.assignFolders(assets, removedIds, "remove")
        } else if (LibraryController.libraryMode === "indexed") {
            OrganizeController.assignFolders(assets, addedIds, "add")
            OrganizeController.assignFolders(assets, removedIds, "remove")
        } else {
            OrganizeController.assignFolders(assets, selectedIds, "replace")
        }
    }

    onAssetIdChanged: folderPicker.close()
    onVisibleChanged: if (!visible) folderPicker.close()
    onReadOnlyChanged: if (readOnly) folderPicker.close()

    Connections {
        target: AppShellController
        function onInspectorOpenChanged(): void {
            if (!AppShellController.inspectorOpen) folderPicker.close()
        }
    }

    Layout.fillWidth: true
    Layout.minimumWidth: 0
    spacing: 6

    RowLayout {
        Layout.fillWidth: true
        Layout.minimumWidth: 0

        MText {
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            text: "所属文件夹"
            color: Theme.textEmphasis
            fontSize: Theme.fontSizeXs
            fontWeight: Theme.weightEmphasis
            elideRight: true
        }

        MIconButton {
            id: addFolderBtn
            objectName: "inspectorAddFolderBtn"
            visible: !foldersRoot.readOnly && foldersRoot.assetId.length > 0
            Layout.preferredWidth: 22
            Layout.preferredHeight: 22
            Layout.minimumWidth: 22
            Layout.minimumHeight: 22
            Layout.alignment: Qt.AlignVCenter
            iconText: "+"
            buttonSize: 22
            active: folderPicker.visible
            tooltipText: "添加文件夹"
            onClicked: foldersRoot.togglePicker()
        }
    }

    Flow {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        spacing: 4
        visible: foldersRoot.folders && foldersRoot.folders.length > 0

        Repeater {
            model: foldersRoot.folders
            delegate: Rectangle {
                id: fChip
                required property var modelData
                width: Math.min(fChipRow.implicitWidth + 14, Math.max(48, foldersRoot.width))
                height: 22
                radius: Theme.radiusXs
                color: Theme.bgElevated
                border.width: 1
                border.color: Theme.borderSubtle
                clip: true

                RowLayout {
                    id: fChipRow
                    anchors.verticalCenter: parent.verticalCenter
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.leftMargin: 7
                    anchors.rightMargin: 7
                    spacing: 4

                    MText {
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        text: fChip.modelData.name
                        color: Theme.textBody
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightRegular
                        elideRight: true
                    }

                    MText {
                        visible: !foldersRoot.readOnly
                        text: "×"
                        color: fRmMouse.containsMouse ? Theme.statusError : Theme.textMuted
                        fontSize: Theme.fontSizeXs

                        MouseArea {
                            id: fRmMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: OrganizeController.assignFolders(
                                [foldersRoot.assetId], [fChip.modelData.id], "remove"
                            )
                        }
                    }
                }
            }
        }
    }

    MText {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        Layout.preferredWidth: 0
        visible: !foldersRoot.folders || foldersRoot.folders.length === 0
        text: "暂未分组"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightRegular
        wrap: true
    }

    FolderPickerPopup {
        id: folderPicker
        onSelectionConfirmed: (selectedIds, addedIds, removedIds) => {
            foldersRoot.applyFolderSelection(selectedIds, addedIds, removedIds)
        }
    }
}
