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
    spacing: 6

    RowLayout {
        Layout.fillWidth: true

        MText {
            Layout.fillWidth: true
            text: "所属文件夹（一图多分组）"
            color: Theme.textEmphasis
            fontSize: Theme.fontSizeXs
            fontWeight: Theme.weightEmphasis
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
        spacing: 4
        visible: foldersRoot.folders && foldersRoot.folders.length > 0

        Repeater {
            model: foldersRoot.folders
            delegate: Rectangle {
                id: fChip
                required property var modelData
                width: fChipRow.implicitWidth + 14
                height: 22
                radius: Theme.radiusXs
                color: Theme.bgElevated
                border.width: 1
                border.color: Theme.borderSubtle

                RowLayout {
                    id: fChipRow
                    anchors.centerIn: parent
                    spacing: 4

                    MText {
                        text: fChip.modelData.name
                        color: Theme.textBody
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightRegular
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
        visible: !foldersRoot.folders || foldersRoot.folders.length === 0
        text: "未分配文件夹（拖到左栏文件夹或点“+ 分组”）"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightRegular
    }

    Flow {
        Layout.fillWidth: true
        spacing: 4
        visible: foldersRoot.pickerOpen && !foldersRoot.readOnly

        Repeater {
            model: LibraryController.flatFolders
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
