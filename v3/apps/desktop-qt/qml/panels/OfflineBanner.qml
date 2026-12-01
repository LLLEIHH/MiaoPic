pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

Rectangle {
    id: bannerRoot

    property string pendingRelocateRootId: ""

    visible: LibraryController.offlineRootCount > 0
    implicitHeight: visible ? (bannerCol.implicitHeight + 16) : 0
    radius: Theme.radiusSm
    color: Theme.bgChrome
    border.width: 1
    border.color: Theme.statusBusy

    FolderDialog {
        id: relocateDialog
        title: "选择新的素材库根目录（Relocate Root）"
        onAccepted: {
            if (bannerRoot.pendingRelocateRootId.length > 0) {
                LibraryController.relocateRoot(
                    bannerRoot.pendingRelocateRootId,
                    LibraryController.urlToLocalPath(relocateDialog.selectedFolder)
                )
                bannerRoot.pendingRelocateRootId = ""
            }
        }
    }

    ColumnLayout {
        id: bannerCol
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.verticalCenter: parent.verticalCenter
        anchors.leftMargin: 12
        anchors.rightMargin: 12
        spacing: 6

        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            Rectangle {
                implicitWidth: 8
                implicitHeight: 8
                radius: 4
                color: Theme.statusBusy
            }

            MText {
                Layout.fillWidth: true
                text: "检测到 " + LibraryController.offlineRootCount + " 个离线卷（元数据已完整保留，未删除任何记录）"
                color: Theme.textEmphasis
                fontSize: Theme.fontSizeMd
                fontWeight: Theme.weightEmphasis
                elideRight: true
            }

            MButton {
                text: "重新检测"
                compact: true
                variant: "default"
                onClicked: LibraryController.refreshOffline()
            }
        }

        Repeater {
            model: LibraryController.offlineRoots
            delegate: RowLayout {
                id: rootRow
                required property var modelData
                Layout.fillWidth: true
                spacing: 8

                MText {
                    Layout.fillWidth: true
                    text: rootRow.modelData.name + "  ·  " + rootRow.modelData.rootPath
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }

                MButton {
                    text: "重新定位..."
                    compact: true
                    variant: "primary"
                    enabled: !LibraryController.readOnly
                    onClicked: {
                        bannerRoot.pendingRelocateRootId = rootRow.modelData.id
                        relocateDialog.open()
                    }
                }
            }
        }
    }
}
