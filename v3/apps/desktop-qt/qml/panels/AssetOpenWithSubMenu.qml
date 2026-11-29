pragma ComponentBehavior: Bound

import QtQuick
import MiaoPic

MContextMenu {
    id: openWithMenu

    property string primaryId: ""
    signal requestPickEditor(string assetId)

    title: "打开方式"
    implicitWidth: 224

    Instantiator {
        model: AssetContextController.externalEditors
        delegate: MContextMenuItem {
            id: edItem
            required property var modelData
            text: String(edItem.modelData.name)
            onTriggered: AssetContextController.openWithEditor(openWithMenu.primaryId, String(edItem.modelData.path))
        }
        onObjectAdded: (index, object) => openWithMenu.insertItem(index, object)
        onObjectRemoved: (index, object) => openWithMenu.removeItem(object)
    }

    MContextSeparator { visible: AssetContextController.externalEditors.length > 0 }

    MContextMenuItem {
        text: "系统默认查看器"
        onTriggered: TransferController.openWithDefaultApp(openWithMenu.primaryId)
    }
    MContextMenuItem {
        text: "选择应用..."
        onTriggered: AssetContextController.openWithSystemPicker(openWithMenu.primaryId)
    }
    MContextMenuItem {
        text: "添加常用编辑器 (.exe)..."
        onTriggered: openWithMenu.requestPickEditor(openWithMenu.primaryId)
    }
}
