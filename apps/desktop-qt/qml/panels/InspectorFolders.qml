pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: foldersRoot

    property string assetId: ""
    property var folders: []
    property bool readOnly: false

    property bool pickerOpen: false

    onAssetIdChanged: foldersRoot.pickerOpen = false

    Layout.fillWidth: true
    Layout.minimumWidth: 0
    spacing: 6

    RowLayout {
        Layout.fillWidth: true
        Layout.minimumWidth: 0

        MText {
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            text: "所属文件夹（一图多分组）"
            color: Theme.textEmphasis
            fontSize: Theme.fontSizeXs
            fontWeight: Theme.weightEmphasis
            elideRight: true
        }

        MButton {
            visible: !foldersRoot.readOnly && foldersRoot.assetId.length > 0
            text: foldersRoot.pickerOpen ? "收起" : "+ 分组"
            compact: true
            variant: "ghost"
            onClicked: foldersRoot.pickerOpen = !foldersRoot.pickerOpen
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

                    Text {
                        visible: !foldersRoot.readOnly
                        text: "×"
                        color: fRmMouse.containsMouse ? Theme.statusError : Theme.textMuted
                        font.pixelSize: Theme.fontSizeXs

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
        text: "未分配文件夹（拖到左栏文件夹或点“+ 分组”）"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightRegular
        wrap: true
    }

    Flow {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        spacing: 4
        visible: foldersRoot.pickerOpen && !foldersRoot.readOnly

        Repeater {
            model: (foldersRoot.pickerOpen && !foldersRoot.readOnly) ? LibraryController.flatFolders : []
            delegate: MButton {
                id: addFBtn
                required property var modelData
                text: "+ " + addFBtn.modelData.name
                compact: true
                variant: "ghost"
                onClicked: {
                    OrganizeController.assignFolders(
                        [foldersRoot.assetId], [addFBtn.modelData.id], "add"
                    )
                }
            }
        }
    }
}
