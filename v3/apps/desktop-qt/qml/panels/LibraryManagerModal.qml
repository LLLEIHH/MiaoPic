pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

/// 素材库管理窗口（切换最近库、打开已有库、新建托管库、导入素材、刷新离线检测与同步入口）
MModal {
    id: managerModal

    signal openImportModal()
    signal openSyncModal()

    property bool creatingNew: false
    property string newLibName: ""

    title: "素材库管理"
    dialogWidth: 560

    onOpenChanged: {
        if (open) {
            creatingNew = false
            newLibName = ""
        }
    }

    FolderDialog {
        id: openLibPicker
        title: "选择已有素材库文件夹"
        onAccepted: {
            SyncController.openLibraryFromDir(selectedFolder.toString())
            managerModal.closed()
        }
    }

    FolderDialog {
        id: createLibPicker
        title: "选择新建托管素材库的存放目录"
        onAccepted: {
            SyncController.createManagedLibrary(selectedFolder.toString(), managerModal.newLibName)
            managerModal.newLibName = ""
            managerModal.creatingNew = false
            managerModal.closed()
        }
    }

    ColumnLayout {
        Layout.fillWidth: true
        spacing: Theme.spacingMd

        // 1. 当前素材库状态与快捷操作
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: curCol.implicitHeight + 20
            radius: Theme.radiusMd
            color: Theme.bgCanvas
            border.width: 1
            border.color: Theme.borderSubtle

            ColumnLayout {
                id: curCol
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.margins: 10
                spacing: 8

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8

                    Rectangle {
                        implicitWidth: 9
                        implicitHeight: 9
                        radius: 5
                        color: {
                            if (!LibraryController.libraryOpen) return Theme.textMuted
                            if (LibraryController.offlineRootCount > 0) return Theme.statusBusy
                            if (LibraryController.readOnly) return Theme.accent
                            return Theme.statusOk
                        }
                    }

                    MText {
                        Layout.fillWidth: true
                        text: LibraryController.libraryName
                        color: Theme.textPrimary
                        fontSize: Theme.fontSizeMd
                        fontWeight: Theme.weightEmphasis
                        elideRight: true
                    }

                    MPill {
                        visible: LibraryController.readOnly
                        label: "只读"
                        active: true
                    }

                    MPill {
                        visible: !LibraryController.readOnly && SyncController.isManagedLibrary
                        label: "托管库"
                    }

                    MPill {
                        visible: !LibraryController.readOnly && !SyncController.isManagedLibrary
                        label: "索引库"
                    }
                }

                MText {
                    Layout.fillWidth: true
                    text: "素材总数 " + LibraryController.countAll + " 项  ·  "
                        + LibraryController.watcherSummary
                        + (SyncController.lastSyncedAt > 0
                            ? "  ·  已同步"
                            : (LibraryController.lastCheckpointSummary.length > 0
                                ? ("  ·  " + LibraryController.lastCheckpointSummary) : ""))
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightRegular
                    elideRight: true
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8

                    MButton {
                        text: "+ 导入素材"
                        compact: true
                        variant: "primary"
                        enabled: LibraryController.libraryOpen && !LibraryController.readOnly
                        onClicked: {
                            managerModal.closed()
                            managerModal.openImportModal()
                        }
                    }

                    MButton {
                        text: "增量同步配置"
                        compact: true
                        onClicked: {
                            managerModal.closed()
                            managerModal.openSyncModal()
                        }
                    }

                    MButton {
                        text: "刷新与离线检测"
                        compact: true
                        onClicked: {
                            LibraryController.refreshOffline()
                            LibraryController.refreshSnapshot()
                        }
                    }

                    Item { Layout.fillWidth: true }
                }
            }
        }

        // 2. 最近素材库列表
        ColumnLayout {
            Layout.fillWidth: true
            spacing: 6

            MText {
                text: "最近素材库（点击一键切换）"
                color: Theme.textEmphasis
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightEmphasis
            }

            Flickable {
                Layout.fillWidth: true
                Layout.preferredHeight: Math.min(220, Math.max(46, recentCol.implicitHeight))
                contentHeight: recentCol.implicitHeight
                clip: true
                boundsBehavior: Flickable.StopAtBounds
                ScrollBar.vertical: MScrollBar {}

                ColumnLayout {
                    id: recentCol
                    width: parent.width
                    spacing: 5

                    Repeater {
                        model: SyncController.recentLibraries
                        delegate: Rectangle {
                            id: libRow
                            required property var modelData
                            readonly property bool isCur: libRow.modelData.isCurrent === true
                            readonly property string rowDb: String(libRow.modelData.dbPath || "")

                            Layout.fillWidth: true
                            implicitHeight: 46
                            radius: Theme.radiusSm
                            color: libRow.isCur ? Theme.bgActive : (libRowMouse.containsMouse ? Theme.bgHover : Theme.bgCanvas)
                            border.width: 1
                            border.color: libRow.isCur ? Theme.accent : Theme.borderSubtle

                            RowLayout {
                                anchors.fill: parent
                                anchors.leftMargin: 10
                                anchors.rightMargin: 8
                                spacing: 8

                                ColumnLayout {
                                    Layout.fillWidth: true
                                    spacing: 2

                                    MText {
                                        Layout.fillWidth: true
                                        text: String(libRow.modelData.name || "未命名库") + (libRow.isCur ? "（当前）" : "")
                                        color: libRow.isCur ? Theme.textPrimary : Theme.textBody
                                        fontSize: Theme.fontSizeMd
                                        fontWeight: libRow.isCur ? Theme.weightEmphasis : Theme.weightRegular
                                        elideRight: true
                                    }

                                    MText {
                                        Layout.fillWidth: true
                                        text: String(libRow.modelData.dirPath || "")
                                        color: Theme.textMuted
                                        fontSize: Theme.fontSizeXs
                                        fontWeight: Theme.weightRegular
                                        elideRight: true
                                    }
                                }

                                MIconButton {
                                    visible: !libRow.isCur
                                    iconText: "✕"
                                    tooltipText: "从最近列表移除"
                                    buttonSize: 24
                                    onClicked: SyncController.removeRecentLibrary(libRow.rowDb)
                                }
                            }

                            MouseArea {
                                id: libRowMouse
                                anchors.fill: parent
                                anchors.rightMargin: libRow.isCur ? 0 : 32
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: {
                                    SyncController.switchLibrary(libRow.rowDb)
                                    managerModal.closed()
                                }
                            }
                        }
                    }

                    MText {
                        visible: !SyncController.recentLibraries || SyncController.recentLibraries.length === 0
                        text: "暂无历史素材库记录"
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightRegular
                    }
                }
            }
        }

        // 3. 新建托管库 / 打开已有库
        RowLayout {
            visible: managerModal.creatingNew
            Layout.fillWidth: true
            spacing: 6

            Rectangle {
                Layout.fillWidth: true
                implicitHeight: 32
                radius: Theme.radiusSm
                color: Theme.bgCanvas
                border.width: 1
                border.color: newLibInput.activeFocus ? Theme.accent : Theme.borderSubtle

                TextInput {
                    id: newLibInput
                    anchors.fill: parent
                    anchors.leftMargin: 10
                    anchors.rightMargin: 10
                    verticalAlignment: TextInput.AlignVCenter
                    text: managerModal.newLibName
                    onTextEdited: managerModal.newLibName = text
                    selectByMouse: true
                    color: Theme.textBody
                    selectionColor: Theme.textSelectionBg
                    selectedTextColor: Theme.textSelectionFg
                    font.family: Theme.fontFamily
                    font.pixelSize: Theme.fontSizeMd
                    font.variableAxes: Theme.fontAxesRegular
                    clip: true

                    MText {
                        anchors.verticalCenter: parent.verticalCenter
                        visible: managerModal.newLibName.length === 0
                        text: "输入新托管素材库名称..."
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                        fontWeight: Theme.weightRegular
                    }
                }
            }

            MButton {
                text: "选择存放目录…"
                compact: true
                variant: "primary"
                onClicked: createLibPicker.open()
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            MButton {
                Layout.fillWidth: true
                text: "打开已有素材库…"
                onClicked: openLibPicker.open()
            }

            MButton {
                Layout.fillWidth: true
                text: managerModal.creatingNew ? "取消新建" : "+ 新建托管素材库"
                variant: managerModal.creatingNew ? "ghost" : "primary"
                onClicked: managerModal.creatingNew = !managerModal.creatingNew
            }
        }
    }
}
