pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

MContextMenu {
    id: folderMenu

    property var targetAssetIds: []
    property bool inFolderView: false

    title: "分组"
    implicitWidth: 210

    MContextMenu {
        id: addFolderMenu
        title: "添加到文件夹（保留原分组）"
        implicitWidth: 204

        Instantiator {
            model: LibraryController.flatFolders
            delegate: MContextMenuItem {
                id: afItem
                required property var modelData
                text: String(afItem.modelData.name)
                onTriggered: OrganizeController.assignFolders(folderMenu.targetAssetIds, [String(afItem.modelData.id)], "add")
            }
            onObjectAdded: (index, object) => addFolderMenu.insertItem(index, object)
            onObjectRemoved: (index, object) => addFolderMenu.removeItem(object)
        }
        MContextMenuItem {
            visible: LibraryController.flatFolders.length === 0
            enabled: false
            text: "暂无文件夹"
        }
    }

    MContextMenu {
        id: moveFolderMenu
        title: "移动到文件夹（替换原分组）"
        implicitWidth: 204

        Instantiator {
            model: LibraryController.flatFolders
            delegate: MContextMenuItem {
                id: mfItem
                required property var modelData
                text: String(mfItem.modelData.name)
                onTriggered: OrganizeController.assignFolders(folderMenu.targetAssetIds, [String(mfItem.modelData.id)], "replace")
            }
            onObjectAdded: (index, object) => moveFolderMenu.insertItem(index, object)
            onObjectRemoved: (index, object) => moveFolderMenu.removeItem(object)
        }
        MContextMenuItem {
            visible: LibraryController.flatFolders.length === 0
            enabled: false
            text: "暂无文件夹"
        }
    }

    MContextSeparator { visible: folderMenu.inFolderView }
    MContextMenuItem {
        visible: folderMenu.inFolderView
        text: "从当前文件夹移除"
        onTriggered: OrganizeController.assignFolders(folderMenu.targetAssetIds, [LibraryController.activeFolderId], "remove")
    }
}
