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
    dialogWidth: 580

    onOpenChanged: {
        if (open) {
            creatingNew = false
            newLibName = ""
            newLibInput.text = ""
        }
    }

    FolderDialog {
        id: openLibPicker
        title: "选择已有素材库文件夹"
        onAccepted: { SyncController.openLibraryFromDir(selectedFolder.toString()); managerModal.closed() }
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
    FolderDialog {
        id: createIndexedLibPicker
        title: "选择索引素材库的保存文件夹（文件夹名即为素材库名）"
        onAccepted: {
            SyncController.createIndexedLibrary(selectedFolder.toString())
            managerModal.creatingNew = false
            managerModal.closed()
        }
    }
    FolderDialog {
        id: joinNasLibPicker
        title: "选择 NAS 共享素材文件夹（多人同时读写，保留真实目录结构）"
        onAccepted: {
            SyncController.joinOrCreateNasSharedLibrary(selectedFolder.toString())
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
            implicitHeight: curCol.implicitHeight + 24
            radius: Theme.radiusMd
            color: Theme.bgSurfaceSubtle
            border.width: 1
            border.color: Theme.borderSubtle

            ColumnLayout {
                id: curCol
                anchors { left: parent.left; right: parent.right; top: parent.top; margins: 12 }
                spacing: 8

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8

                    Item {
                        id: libDotWrap
                        implicitWidth: 12; implicitHeight: 12
                        readonly property color dotColor: !LibraryController.libraryOpen ? Theme.textMuted
                             : (LibraryController.offlineRootCount > 0 ? Theme.statusBusy
                             : (LibraryController.readOnly ? Theme.accent : Theme.statusOk))

                        Rectangle { anchors.centerIn: parent; width: 12; height: 12; radius: 6; color: libDotWrap.dotColor; opacity: 0.24 }
                        Rectangle { anchors.centerIn: parent; width: 8; height: 8; radius: 4; color: libDotWrap.dotColor }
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
                        label: LibraryController.readOnly ? "只读"
                             : (SyncController.isNasShared ? "NAS 共享库"
                             : (SyncController.isManagedLibrary ? "托管库" : "索引库"))
                        active: LibraryController.readOnly || SyncController.isNasShared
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
                    elideRight: true
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8

                    MButton {
                        text: "导入素材"; compact: true; variant: "primary"
                        enabled: LibraryController.libraryOpen && !LibraryController.readOnly
                        onClicked: { managerModal.openImportModal(); managerModal.closed() }
                    }
                    MButton {
                        visible: SyncController.syncSupported && !LibraryController.readOnly
                        text: SyncController.syncing ? "同步中…" : "立即同步"; compact: true
                        enabled: !SyncController.syncing
                        onClicked: SyncController.syncNow()
                    }
                    MButton {
                        text: "同步配置"; compact: true
                        onClicked: { managerModal.openSyncModal(); managerModal.closed() }
                    }
                    MButton {
                        text: "刷新与离线检测"; compact: true
                        onClicked: { LibraryController.refreshOffline(true); LibraryController.refreshSnapshot() }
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
                                anchors { fill: parent; leftMargin: 10; rightMargin: 8 }
                                spacing: 8

                                ColumnLayout {
                                    Layout.fillWidth: true
                                    spacing: 2

                                    RowLayout {
                                        Layout.fillWidth: true
                                        spacing: 6

                                        MText {
                                            Layout.fillWidth: true
                                            text: String(libRow.modelData.name || "未命名库") + (libRow.isCur ? "（当前）" : "")
                                            color: libRow.isCur ? Theme.textPrimary : Theme.textBody
                                            fontSize: Theme.fontSizeMd
                                            fontWeight: libRow.isCur ? Theme.weightEmphasis : Theme.weightRegular
                                            elideRight: true
                                        }
                                        MPill {
                                            visible: libRow.modelData.isNasShared === true
                                            label: "NAS"
                                            active: libRow.isCur
                                        }
                                    }

                                    MText {
                                        Layout.fillWidth: true
                                        text: String(libRow.modelData.dirPath || "")
                                        color: Theme.textMuted
                                        fontSize: Theme.fontSizeXs
                                        elideRight: true
                                    }
                                }

                                MIconButton {
                                    visible: !libRow.isCur
                                    iconText: "✕"; tooltipText: "从最近列表移除"
                                    buttonSize: 26; iconSize: 14
                                    onClicked: SyncController.removeRecentLibrary(libRow.rowDb)
                                }
                            }

                            MouseArea {
                                id: libRowMouse
                                anchors { fill: parent; rightMargin: libRow.isCur ? 0 : 32 }
                                hoverEnabled: true
                                cursorShape: libRow.isCur ? Qt.ArrowCursor : Qt.PointingHandCursor
                                onClicked: {
                                    if (libRow.isCur) return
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
                    }
                }
            }
        }

        // 3. 新建托管库 / 打开已有库
        RowLayout {
            visible: managerModal.creatingNew
            Layout.fillWidth: true
            spacing: 6

            MTextField {
                id: newLibInput
                fieldHeight: 32
                sidePadding: 10
                fontSize: Theme.fontSizeMd
                bgColor: Theme.bgCanvas
                textColor: Theme.textBody
                placeholder: "输入新托管素材库名称..."
                onEdited: (t) => managerModal.newLibName = t
                Binding {
                    target: newLibInput
                    property: "text"
                    value: managerModal.newLibName
                    when: !newLibInput.inputFocused
                    restoreMode: Binding.RestoreNone
                }
            }

            MButton {
                text: "选择存放目录…"; compact: true; variant: "primary"
                onClicked: createLibPicker.open()
            }
        }

        GridLayout {
            Layout.fillWidth: true
            Layout.topMargin: 4
            columns: 2
            uniformCellWidths: true
            columnSpacing: 10
            rowSpacing: 10

            Repeater {
                model: [
                    { id: "nas", text: "连接 NAS 共享库（多人协作）" },
                    { id: "open", text: "打开已有库…" },
                    { id: "indexed", text: "新建索引素材库" },
                    { id: "managed", text: "" }
                ]
                delegate: MButton {
                    id: gridActBtn
                    required property var modelData
                    readonly property bool isManagedBtn: gridActBtn.modelData.id === "managed"

                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    Layout.preferredHeight: 36
                    leftPadding: 14
                    rightPadding: 14
                    text: isManagedBtn ? (managerModal.creatingNew ? "取消新建" : "新建托管素材库") : String(gridActBtn.modelData.text)
                    variant: (isManagedBtn && managerModal.creatingNew) ? "ghost" : "default"
                    onClicked: {
                        const actId = String(gridActBtn.modelData.id)
                        if (actId === "nas") joinNasLibPicker.open()
                        else if (actId === "open") openLibPicker.open()
                        else if (actId === "indexed") createIndexedLibPicker.open()
                        else managerModal.creatingNew = !managerModal.creatingNew
                    }
                }
            }
        }
    }
}
