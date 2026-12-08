pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

MContextMenu {
    id: folderMenu

    property var targetAssetIds: []
    property bool inFolderView: false

    title: "分组"
    autoFitWidth: true
    implicitWidth: 168

    // 三级文件夹选择器：顶部实时搜索框 + 默认仅展示最近查看过的最多 10 个文件夹
    component FolderPickerList: Item {
        id: pickerRoot

        property bool menuOpen: false
        property string assignMode: "add"
        property var assetIds: []
        property string searchQuery: ""
        signal picked()
        signal cancelRequested()

        readonly property bool searching: pickerRoot.searchQuery.trim().length > 0
        readonly property var folders: {
            if (!pickerRoot.menuOpen) return []
            return pickerRoot.searching
                ? LibraryController.searchFolders(pickerRoot.searchQuery, 30)
                : LibraryController.recentFolders
        }
        readonly property int rowCount: pickerRoot.folders ? pickerRoot.folders.length : 0
        readonly property int listHeight: pickerRoot.rowCount === 0 ? 34 : Math.min(320, pickerRoot.rowCount * 32)

        function commitFolder(fid: string): void {
            if (!fid || fid.length === 0) return
            OrganizeController.assignFolders(pickerRoot.assetIds, [fid], pickerRoot.assignMode)
            LibraryController.recordRecentFolder(fid)
            pickerRoot.picked()
        }

        implicitWidth: 232
        implicitHeight: 36 + 22 + pickerRoot.listHeight
        width: implicitWidth
        height: implicitHeight

        onMenuOpenChanged: {
            if (pickerRoot.menuOpen) {
                pickerRoot.searchQuery = ""
                searchInput.text = ""
                folderListView.positionViewAtBeginning()
                Qt.callLater(() => {
                    if (pickerRoot.menuOpen) {
                        searchInput.forceActiveFocus()
                    }
                })
            } else {
                searchInput.focus = false
                pickerRoot.searchQuery = ""
                searchInput.text = ""
            }
        }

        ColumnLayout {
            anchors.fill: parent
            spacing: 0

            // 1. 顶部实时搜索框
            Item {
                Layout.fillWidth: true
                Layout.preferredHeight: 36

                Rectangle {
                    anchors.fill: parent
                    anchors.leftMargin: 4
                    anchors.rightMargin: 4
                    anchors.topMargin: 3
                    anchors.bottomMargin: 3
                    radius: Theme.radiusXs
                    color: searchInput.activeFocus ? Theme.bgInputFocus : Theme.bgInput
                    border.width: 1
                    border.color: searchInput.activeFocus ? Theme.accent : Theme.borderSubtle

                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: 8
                        anchors.rightMargin: 6
                        spacing: 6

                        MIcon {
                            Layout.alignment: Qt.AlignVCenter
                            name: "search"
                            size: 12
                            color: searchInput.activeFocus ? Theme.accentText : Theme.textMuted
                        }

                        Item {
                            Layout.fillWidth: true
                            Layout.fillHeight: true

                            TextInput {
                                id: searchInput
                                anchors.fill: parent
                                verticalAlignment: TextInput.AlignVCenter
                                color: Theme.textPrimary
                                selectionColor: Theme.textSelectionBg
                                selectedTextColor: Theme.textSelectionFg
                                selectByMouse: true
                                clip: true
                                font.family: Theme.fontFamilyUI
                                font.pixelSize: Theme.fontSizeSm
                                font.variableAxes: Theme.fontAxesRegular
                                onTextEdited: pickerRoot.searchQuery = text
                                onAccepted: {
                                    if (pickerRoot.rowCount > 0 && pickerRoot.folders[0]) {
                                        pickerRoot.commitFolder(String(pickerRoot.folders[0].id || ""))
                                    }
                                }
                                Keys.onEscapePressed: {
                                    if (pickerRoot.searchQuery.length > 0) {
                                        pickerRoot.searchQuery = ""
                                        searchInput.text = ""
                                    } else {
                                        pickerRoot.cancelRequested()
                                    }
                                }
                            }

                            MText {
                                visible: searchInput.text.length === 0
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.verticalCenter: parent.verticalCenter
                                text: "搜索文件夹..."
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeSm
                                elideRight: true
                            }
                        }

                        Rectangle {
                            visible: pickerRoot.searchQuery.length > 0
                            Layout.alignment: Qt.AlignVCenter
                            implicitWidth: 16
                            implicitHeight: 16
                            radius: 8
                            color: clearMouse.containsMouse ? Theme.bgHover : "transparent"

                            MText {
                                anchors.centerIn: parent
                                text: "×"
                                color: Theme.textSecondary
                                fontSize: Theme.fontSizeXs
                            }

                            MouseArea {
                                id: clearMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: {
                                    pickerRoot.searchQuery = ""
                                    searchInput.text = ""
                                    searchInput.forceActiveFocus()
                                }
                            }
                        }
                    }
                }
            }

            // 2. 分区提示行
            Item {
                Layout.fillWidth: true
                Layout.preferredHeight: 22

                MText {
                    anchors.left: parent.left
                    anchors.leftMargin: 10
                    anchors.right: parent.right
                    anchors.rightMargin: 10
                    anchors.verticalCenter: parent.verticalCenter
                    text: pickerRoot.searching
                        ? ("搜索结果 (" + pickerRoot.rowCount + ")")
                        : "最近查看"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            // 3. 最近查看（最多 10 个）或全库搜索结果列表
            Item {
                Layout.fillWidth: true
                Layout.preferredHeight: pickerRoot.listHeight

                MText {
                    visible: pickerRoot.rowCount === 0
                    anchors.left: parent.left
                    anchors.leftMargin: 10
                    anchors.right: parent.right
                    anchors.rightMargin: 10
                    anchors.verticalCenter: parent.verticalCenter
                    text: pickerRoot.searching ? "未找到匹配的文件夹" : "暂无最近查看，可上方搜索"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }

                ListView {
                    id: folderListView
                    visible: pickerRoot.rowCount > 0
                    anchors.fill: parent
                    clip: true
                    boundsBehavior: Flickable.StopAtBounds
                    model: pickerRoot.folders
                    ScrollBar.vertical: MScrollBar { id: pickerVBar }

                    delegate: Rectangle {
                        id: fRow
                        required property var modelData
                        readonly property string dotColor: (fRow.modelData && fRow.modelData.color)
                            ? String(fRow.modelData.color) : ""

                        width: Math.max(0, folderListView.width - (pickerVBar.visible ? 8 : 0))
                        height: 32
                        radius: Theme.radiusXs
                        color: rowMouse.containsMouse ? Theme.bgHover : "transparent"

                        Rectangle {
                            id: fDot
                            anchors.left: parent.left
                            anchors.leftMargin: 10
                            anchors.verticalCenter: parent.verticalCenter
                            width: 6
                            height: 6
                            radius: 3
                            color: fRow.dotColor.length > 0 ? fRow.dotColor : Theme.textMuted
                        }

                        MText {
                            anchors.left: fDot.right
                            anchors.leftMargin: 8
                            anchors.right: parent.right
                            anchors.rightMargin: 10
                            anchors.verticalCenter: parent.verticalCenter
                            text: String(fRow.modelData.name || "")
                            color: Theme.textBody
                            fontSize: Theme.fontSizeMd
                            fontWeight: Theme.weightRegular
                            elideRight: true
                        }

                        MouseArea {
                            id: rowMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: pickerRoot.commitFolder(String(fRow.modelData.id || ""))
                        }
                    }
                }
            }
        }
    }

    MContextMenu {
        id: addFolderMenu
        title: "添加到文件夹"
        implicitWidth: addFolderPicker.implicitWidth + 8

        FolderPickerList {
            id: addFolderPicker
            menuOpen: addFolderMenu.visible
            assignMode: "add"
            assetIds: folderMenu.targetAssetIds
            onPicked: addFolderMenu.dismiss()
            onCancelRequested: addFolderMenu.close()
        }
    }

    MContextMenu {
        id: moveFolderMenu
        title: "移动到文件夹"
        implicitWidth: moveFolderPicker.implicitWidth + 8

        FolderPickerList {
            id: moveFolderPicker
            menuOpen: moveFolderMenu.visible
            assignMode: "replace"
            assetIds: folderMenu.targetAssetIds
            onPicked: moveFolderMenu.dismiss()
            onCancelRequested: moveFolderMenu.close()
        }
    }

    MContextSeparator { visible: folderMenu.inFolderView }
    MContextMenuItem {
        visible: folderMenu.inFolderView
        text: "从当前文件夹移除"
        onTriggered: OrganizeController.assignFolders(folderMenu.targetAssetIds, [LibraryController.activeFolderId], "remove")
    }
}
