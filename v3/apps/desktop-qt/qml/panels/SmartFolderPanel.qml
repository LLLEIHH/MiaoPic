pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: sfPanel

    signal requestCreateSmartFolder(string initialQuery)
    signal requestRenameSmartFolder(string id, string currentName)

    property string editingSmartId: ""

    function cancelInlineRename(): void {
        sfPanel.editingSmartId = ""
    }

    Layout.fillWidth: true
    spacing: 2

    RowLayout {
        Layout.fillWidth: true
        Layout.leftMargin: 8
        Layout.rightMargin: 6
        Layout.preferredHeight: 24
        spacing: 4

        MText {
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            Layout.alignment: Qt.AlignVCenter
            text: "智能集合 (" + LibraryController.smartFolders.length + ")"
            color: Theme.textEmphasis
            fontSize: Theme.fontSizeXs
            fontWeight: Theme.weightEmphasis
            elideRight: true
        }

        MIconButton {
            id: createSmartFolderBtn
            objectName: "createSmartFolderPlusBtn"
            visible: !LibraryController.readOnly
            enabled: LibraryController.libraryOpen
            Layout.preferredWidth: 22
            Layout.preferredHeight: 22
            Layout.minimumWidth: 22
            Layout.minimumHeight: 22
            Layout.alignment: Qt.AlignVCenter
            iconText: "+"
            tooltipText: "新建智能文件夹"
            buttonSize: 22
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
                && LibraryController.activeSection === "smart"
                && LibraryController.activeSmartFolderId === sfRow.sfId
            readonly property bool isInlineRenaming: sfPanel.editingSmartId.length > 0
                && sfPanel.editingSmartId === sfRow.sfId

            Layout.fillWidth: true
            implicitHeight: 30
            radius: Theme.radiusSm
            color: sfRow.active ? Theme.bgActive : ((sfHover.hovered && !sfRow.isInlineRenaming) ? Theme.bgHover : "transparent")

            HoverHandler { id: sfHover }

            MouseArea {
                visible: !sfRow.isInlineRenaming
                anchors.fill: parent
                cursorShape: Qt.PointingHandCursor
                onClicked: {
                    sfPanel.editingSmartId = ""
                    AppShellController.activePage = "gallery"
                    LibraryController.selectSmartFolder(sfRow.sfId)
                }
            }

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 8
                anchors.rightMargin: 6
                spacing: 7

                MIcon {
                    Layout.alignment: Qt.AlignVCenter
                    Layout.preferredWidth: 16
                    Layout.preferredHeight: 16
                    name: "smart"
                    size: 16
                    color: sfRow.active ? Theme.accent : Theme.textSecondary
                }

                MText {
                    visible: !sfRow.isInlineRenaming
                    Layout.fillWidth: true
                    Layout.alignment: Qt.AlignVCenter
                    text: sfRow.sfName
                    color: sfRow.active ? Theme.textPrimary : Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: sfRow.active ? Theme.weightEmphasis : Theme.weightRegular
                    elideRight: true
                }

                Rectangle {
                    id: sfRenameBox
                    visible: sfRow.isInlineRenaming
                    Layout.fillWidth: true
                    Layout.alignment: Qt.AlignVCenter
                    implicitHeight: 24
                    radius: Theme.radiusXs
                    color: Theme.bgElevated
                    border.width: 1
                    border.color: Theme.accent
                    property bool omniBarFocusContainer: true

                    TextInput {
                        id: sfRenameInput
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
                            sfRenameInput.done = false
                            sfRenameInput.focusArmed = false
                            sfRenameInput.text = sfRow.sfName
                            sfRenameFocusTimer.restart()
                        }

                        function commitRename(): void {
                            if (sfRenameInput.done) return
                            sfRenameInput.done = true
                            const nextName = sfRenameInput.text.trim()
                            const targetId = sfRow.sfId
                            const orig = sfRow.sfName
                            sfPanel.editingSmartId = ""
                            if (nextName.length > 0 && nextName !== orig) {
                                SearchController.renameSmartFolder(targetId, nextName)
                            }
                        }

                        function cancelRename(): void {
                            if (sfRenameInput.done) return
                            sfRenameInput.done = true
                            sfPanel.editingSmartId = ""
                        }

                        Keys.onReturnPressed: sfRenameInput.commitRename()
                        Keys.onEnterPressed: sfRenameInput.commitRename()
                        Keys.onEscapePressed: sfRenameInput.cancelRename()

                        onActiveFocusChanged: {
                            if (activeFocus) {
                                sfRenameInput.focusArmed = true
                            } else if (sfRenameInput.focusArmed && !sfRenameInput.done && sfRow.isInlineRenaming) {
                                sfRenameInput.commitRename()
                            }
                        }
                    }

                    Timer {
                        id: sfRenameFocusTimer
                        interval: 25
                        repeat: false
                        onTriggered: {
                            if (!sfRow.isInlineRenaming || sfRenameInput.done) return
                            sfRenameInput.forceActiveFocus()
                            sfRenameInput.selectAll()
                        }
                    }

                    Connections {
                        target: sfRow
                        function onIsInlineRenamingChanged(): void {
                            if (sfRow.isInlineRenaming) {
                                sfRenameInput.startEditing()
                            }
                        }
                    }
                }

                RowLayout {
                    visible: sfHover.hovered && !sfRow.isInlineRenaming && !LibraryController.readOnly
                    Layout.alignment: Qt.AlignVCenter
                    spacing: 2

                    MIconButton {
                        iconText: "✎"
                        tooltipText: "重命名智能文件夹"
                        buttonSize: 20
                        onClicked: sfPanel.editingSmartId = sfRow.sfId
                    }

                    MIconButton {
                        iconText: "✕"
                        tooltipText: "删除智能文件夹"
                        buttonSize: 20
                        onClicked: SearchController.deleteSmartFolder(sfRow.sfId)
                    }
                }

                MText {
                    visible: !sfRow.isInlineRenaming && (!sfHover.hovered || LibraryController.readOnly)
                    Layout.alignment: Qt.AlignVCenter
                    text: String(sfRow.sfCount)
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightRegular
                }
            }
        }
    }

    MText {
        visible: LibraryController.smartFolders.length === 0
        Layout.leftMargin: 8
        text: "暂无智能文件夹（可在指令栏一键保存）"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightRegular
        elideRight: true
        Layout.fillWidth: true
    }
}
