pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

MModal {
    id: modalRoot

    property string backendInput: "fs"
    property string remotePathInput: ""
    property string deviceIdInput: ""
    property bool thinClientInput: false
    property bool autoSyncInput: false
    property bool dirty: false

    title: "多设备同步"
    dialogWidth: 600

    function syncFieldsFromController(): void {
        backendInput = SyncController.backendType.length > 0 ? SyncController.backendType : "fs"
        remotePathInput = SyncController.remotePath
        deviceIdInput = SyncController.deviceId
        if (remotePathField.text !== remotePathInput) remotePathField.text = remotePathInput
        if (deviceIdField.text !== deviceIdInput) deviceIdField.text = deviceIdInput
        thinClientInput = SyncController.thinClient
        autoSyncInput = SyncController.autoSync
        dirty = false
    }

    function refreshOnOpen(): void {
        if (!open) return
        dirty = false
        SyncController.refreshSyncStatus()
        syncFieldsFromController()
    }

    function submitSync(runSync: bool): void {
        modalRoot.dirty = false
        if (runSync) {
            SyncController.saveAndSync(backendInput, remotePathInput, deviceIdInput, thinClientInput, autoSyncInput)
        } else {
            SyncController.saveSyncConfig(backendInput, remotePathInput, deviceIdInput, thinClientInput, autoSyncInput, false)
        }
    }

    Component.onCompleted: refreshOnOpen()
    onOpenChanged: refreshOnOpen()

    Connections {
        target: SyncController
        function onSyncStateChanged(): void {
            if (modalRoot.open && !SyncController.syncing && !modalRoot.dirty) modalRoot.syncFieldsFromController()
        }
    }

    FolderDialog {
        id: remoteDirPicker
        title: "选择同步目录"
        onAccepted: {
            modalRoot.remotePathInput = SyncController.normalizePathOrUrl(selectedFolder.toString())
            remotePathField.text = modalRoot.remotePathInput
            modalRoot.dirty = true
        }
    }

    ColumnLayout {
        Layout.fillWidth: true
        spacing: Theme.spacingMd

        // 架构红线与库模式状态栏
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: statusCol.implicitHeight + 24
            radius: Theme.radiusMd
            color: SyncController.syncSupported ? Theme.bgSurfaceSubtle : Theme.statusBusySoft
            border.width: 1
            border.color: SyncController.syncSupported ? Theme.borderSubtle : Theme.statusBusyRing

            ColumnLayout {
                id: statusCol
                anchors { left: parent.left; right: parent.right; top: parent.top; margins: 12 }
                spacing: 6

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8

                    MText {
                        text: "当前素材库：" + LibraryController.libraryName
                        color: Theme.textEmphasis
                        fontSize: Theme.fontSizeMd
                        fontWeight: Theme.weightEmphasis
                    }
                    MPill {
                        label: SyncController.isNasShared ? "NAS 共享库"
                             : (SyncController.isManagedLibrary ? "托管库" : "本地索引库")
                        active: SyncController.syncSupported
                    }
                    Item { Layout.fillWidth: true }
                    MButton {
                        visible: !SyncController.syncSupported && !LibraryController.readOnly
                        text: "转为可同步库"; compact: true; variant: "primary"
                        onClicked: SyncController.ensureManagedRoot(LibraryController.libraryName)
                    }
                }

                MText {
                    Layout.fillWidth: true
                    text: SyncController.isNasShared
                        ? ("共享目录：" + SyncController.nasRootPath + "  ·  上次同步：" + SyncController.lastSyncedAtText + "  ·  设备：" + SyncController.trackedDevices)
                        : (SyncController.isManagedLibrary
                            ? ("库目录：" + SyncController.managedRootPath + "  ·  上次同步：" + SyncController.lastSyncedAtText + "  ·  设备：" + SyncController.trackedDevices)
                            : "本地索引库不支持同步。多人共用 NAS 请在「素材库管理」连接 NAS 共享库。")
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                    wrap: true
                    maxLines: 3
                }
            }
        }

        // 后端选择与远端目录配置
        ColumnLayout {
            Layout.fillWidth: true
            spacing: 8

            RowLayout {
                Layout.fillWidth: true
                spacing: 6

                MText { Layout.preferredWidth: 88; text: "同步方式："; color: Theme.textSecondary; fontSize: Theme.fontSizeXs }
                MButton {
                    text: "本地 / NAS / 挂载盘"; compact: true
                    active: modalRoot.backendInput === "fs"
                    onClicked: { modalRoot.backendInput = "fs"; modalRoot.dirty = true }
                }
                MText {
                    Layout.fillWidth: true
                    text: "网盘或云存储可挂载为本地盘后使用"
                    color: Theme.textMuted; fontSize: Theme.fontSizeXs; elideRight: true
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 6

                MText { Layout.preferredWidth: 88; text: "同步目录："; color: Theme.textSecondary; fontSize: Theme.fontSizeXs }
                MTextField {
                    id: remotePathField
                    fieldHeight: 30
                    monospace: true
                    fontSize: Theme.fontSizeXs
                    bgColor: Theme.bgCanvas
                    readOnly: SyncController.isNasShared
                    textColor: SyncController.isNasShared ? Theme.textMuted : Theme.textBody
                    placeholder: "选择同步共享目录..."
                    onEdited: (t) => { modalRoot.remotePathInput = t; modalRoot.dirty = true }
                    Binding {
                        target: remotePathField
                        property: "text"
                        value: modalRoot.remotePathInput
                        when: !remotePathField.inputFocused
                        restoreMode: Binding.RestoreNone
                    }
                }
                MButton {
                    text: "浏览..."; compact: true; enabled: !SyncController.isNasShared
                    onClicked: remoteDirPicker.open()
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 6

                MText { Layout.preferredWidth: 88; text: "本机设备 ID："; color: Theme.textSecondary; fontSize: Theme.fontSizeXs }
                MTextField {
                    id: deviceIdField
                    Layout.minimumWidth: 160
                    fieldHeight: 28
                    monospace: true
                    fontSize: Theme.fontSizeXs
                    bgColor: Theme.bgCanvas
                    textColor: Theme.textBody
                    onEdited: (t) => { modalRoot.deviceIdInput = t; modalRoot.dirty = true }
                    Binding {
                        target: deviceIdField
                        property: "text"
                        value: modalRoot.deviceIdInput
                        when: !deviceIdField.inputFocused
                        restoreMode: Binding.RestoreNone
                    }
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 6

                Item { Layout.preferredWidth: 88 }
                MButton {
                    text: modalRoot.autoSyncInput ? "✓ 自动同步（每 20 秒）" : "自动同步"
                    compact: true; active: modalRoot.autoSyncInput
                    onClicked: { modalRoot.autoSyncInput = !modalRoot.autoSyncInput; modalRoot.dirty = true }
                }
                MButton {
                    visible: !SyncController.isNasShared
                    text: modalRoot.thinClientInput ? "✓ 按需下载原图（省空间）" : "按需下载原图（省空间）"
                    compact: true; active: modalRoot.thinClientInput
                    onClicked: { modalRoot.thinClientInput = !modalRoot.thinClientInput; modalRoot.dirty = true }
                }
                Item { Layout.fillWidth: true }
            }
        }

        // 最近同步报告 / 错误提示
        Rectangle {
            Layout.fillWidth: true
            visible: SyncController.lastSyncSummary.length > 0 || SyncController.lastError.length > 0
            implicitHeight: repCol.implicitHeight + 14
            radius: Theme.radiusSm
            color: Theme.bgCanvas
            border.width: 1
            border.color: SyncController.lastError.length > 0 ? Theme.statusError : Theme.borderDivider

            ColumnLayout {
                id: repCol
                anchors { left: parent.left; right: parent.right; top: parent.top; margins: 7 }
                spacing: 4

                MText {
                    Layout.fillWidth: true
                    text: SyncController.lastError.length > 0 ? SyncController.lastError : SyncController.lastSyncSummary
                    color: SyncController.lastError.length > 0 ? Theme.statusError : Theme.textBody
                    fontSize: Theme.fontSizeXs
                    maxLines: 2
                }

                MText {
                    visible: SyncController.lastError.length === 0 && SyncController.lastReport && SyncController.lastReport.deviceId !== undefined
                    Layout.fillWidth: true
                    text: {
                        const r = SyncController.lastReport
                        if (!r || r.deviceId === undefined) return ""
                        const thumbPart = "同步记录 " + r.pulledSegments + " · 缩略图 ↑" + r.thumbsUploaded + " ↓" + r.thumbsDownloaded
                        if (SyncController.isNasShared) {
                            return "新增图 " + (r.diskAdded || 0) + " · 新目录 " + (r.diskFoldersAdded || 0) + " · " + thumbPart
                        }
                        return thumbPart + " · 原图 ↑" + r.blobsUploaded + " ↓" + r.blobsDownloaded
                            + (r.thinClient ? " · 按需模式" : " · 全量模式")
                    }
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                }
            }
        }

        // 底部主操作栏
        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            MText {
                Layout.fillWidth: true
                text: "增量同步，不会直接覆盖本地数据"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
            }
            MButton {
                text: "保存"; compact: true
                enabled: !LibraryController.readOnly && !SyncController.syncing && SyncController.syncSupported
                onClicked: modalRoot.submitSync(false)
            }
            MButton {
                text: SyncController.syncing ? "同步中..." : "立即同步"; compact: true; variant: "primary"
                enabled: !LibraryController.readOnly && !SyncController.syncing && SyncController.syncSupported && modalRoot.remotePathInput.trim().length > 0
                onClicked: modalRoot.submitSync(true)
            }
        }
    }
}
