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

    title: "无服务端增量同步（OpLog + LWW + BLAKE3 CAS）"
    dialogWidth: 600

    function syncFieldsFromController(): void {
        backendInput = SyncController.backendType.length > 0 ? SyncController.backendType : "fs"
        remotePathInput = SyncController.remotePath
        deviceIdInput = SyncController.deviceId
        thinClientInput = SyncController.thinClient
        autoSyncInput = SyncController.autoSync
    }

    onOpenChanged: {
        if (open) {
            SyncController.refreshSyncStatus()
            syncFieldsFromController()
        }
    }

    Connections {
        target: SyncController
        function onSyncStateChanged(): void {
            if (modalRoot.open && !SyncController.syncing) {
                modalRoot.syncFieldsFromController()
            }
        }
    }

    FolderDialog {
        id: remoteDirPicker
        title: "选择远端同步共享目录（本地/SMB/NAS/网盘同步盘）"
        onAccepted: {
            modalRoot.remotePathInput = SyncController.normalizePathOrUrl(selectedFolder.toString())
        }
    }

    ColumnLayout {
        Layout.fillWidth: true
        spacing: Theme.spacingMd

        // 架构红线与库模式状态栏
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: statusCol.implicitHeight + 16
            radius: Theme.radiusMd
            color: Theme.bgCanvas
            border.width: 1
            border.color: SyncController.isManagedLibrary ? Theme.borderSubtle : Theme.statusBusy

            ColumnLayout {
                id: statusCol
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.margins: 8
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
                        label: SyncController.isManagedLibrary ? "托管库 · 可同步" : "本地索引库"
                        active: SyncController.isManagedLibrary
                    }

                    Item { Layout.fillWidth: true }

                    MButton {
                        visible: !SyncController.isManagedLibrary && !LibraryController.readOnly
                        text: "初始化托管根目录"
                        compact: true
                        variant: "primary"
                        onClicked: SyncController.ensureManagedRoot(LibraryController.libraryName)
                    }
                }

                MText {
                    Layout.fillWidth: true
                    text: SyncController.isManagedLibrary
                        ? ("托管目录：" + SyncController.managedRootPath + "  |  上次同步：" + SyncController.lastSyncedAtText + "  |  设备数：" + SyncController.trackedDevices)
                        : "跨端增量同步仅面向托管库模式。严禁直接同步 library.db，所有设备仅同步 oplogs/{device_id}/、thumbs/ 与 blobs/。"
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                    maxLines: 2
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

                MText {
                    Layout.preferredWidth: 88
                    text: "同步后端："
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                }

                MButton {
                    text: "本地 / SMB / NAS / 挂载盘 (fs)"
                    compact: true
                    active: modalRoot.backendInput === "fs"
                    onClicked: modalRoot.backendInput = "fs"
                }

                MText {
                    Layout.fillWidth: true
                    text: "WebDAV / S3 可先挂载为本地盘符后使用 fs 后端"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 6

                MText {
                    Layout.preferredWidth: 88
                    text: "同步目录："
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                }

                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: 30
                    radius: Theme.radiusSm
                    color: Theme.bgCanvas
                    border.width: 1
                    border.color: Theme.borderSubtle

                    TextInput {
                        anchors.fill: parent
                        anchors.leftMargin: 8
                        anchors.rightMargin: 8
                        verticalAlignment: TextInput.AlignVCenter
                        text: modalRoot.remotePathInput
                        onTextEdited: modalRoot.remotePathInput = text
                        selectByMouse: true
                        color: Theme.textBody
                        selectionColor: Theme.textSelectionBg
                        selectedTextColor: Theme.textSelectionFg
                        font.family: Theme.monoFamily
                        font.pixelSize: Theme.fontSizeXs
                        font.variableAxes: Theme.fontAxesRegular
                        clip: true

                        MText {
                            anchors.verticalCenter: parent.verticalCenter
                            visible: modalRoot.remotePathInput.length === 0
                            text: "选择共享目录（用于存放 oplogs/、thumbs/、blobs/）..."
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                        }
                    }
                }

                MButton {
                    text: "浏览..."
                    compact: true
                    onClicked: remoteDirPicker.open()
                }
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: 6

                MText {
                    Layout.preferredWidth: 88
                    text: "本机设备 ID："
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                }

                Rectangle {
                    Layout.preferredWidth: 220
                    implicitHeight: 28
                    radius: Theme.radiusSm
                    color: Theme.bgCanvas
                    border.width: 1
                    border.color: Theme.borderSubtle

                    TextInput {
                        anchors.fill: parent
                        anchors.leftMargin: 8
                        anchors.rightMargin: 8
                        verticalAlignment: TextInput.AlignVCenter
                        text: modalRoot.deviceIdInput
                        onTextEdited: modalRoot.deviceIdInput = text
                        selectByMouse: true
                        color: Theme.textBody
                        selectionColor: Theme.textSelectionBg
                        selectedTextColor: Theme.textSelectionFg
                        font.family: Theme.monoFamily
                        font.pixelSize: Theme.fontSizeXs
                        font.variableAxes: Theme.fontAxesRegular
                        clip: true
                    }
                }

                MButton {
                    text: modalRoot.thinClientInput ? "✓ 瘦客户端（按需拉原图）" : "瘦客户端（按需拉原图）"
                    compact: true
                    active: modalRoot.thinClientInput
                    onClicked: modalRoot.thinClientInput = !modalRoot.thinClientInput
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
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.margins: 7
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
                        return "分片拉取 " + r.pulledSegments + " · 缩略图 ↑" + r.thumbsUploaded + " ↓" + r.thumbsDownloaded
                            + " · 原图 ↑" + r.blobsUploaded + " ↓" + r.blobsDownloaded
                            + (r.thinClient ? " · 瘦客户端模式" : " · 全量模式")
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
                text: "三层分离安全约定：绝不同步 .db/.db-wal，按 HLC 时间戳字段级 LWW 合并"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
            }

            MButton {
                text: "保存配置"
                compact: true
                enabled: !LibraryController.readOnly && !SyncController.syncing
                onClicked: SyncController.saveSyncConfig(
                    modalRoot.backendInput,
                    modalRoot.remotePathInput,
                    modalRoot.deviceIdInput,
                    modalRoot.thinClientInput,
                    modalRoot.autoSyncInput,
                    false
                )
            }

            MButton {
                text: SyncController.syncing ? "同步中..." : "立即双向同步"
                compact: true
                variant: "primary"
                enabled: !LibraryController.readOnly && !SyncController.syncing && SyncController.isManagedLibrary && modalRoot.remotePathInput.trim().length > 0
                onClicked: SyncController.saveAndSync(
                    modalRoot.backendInput,
                    modalRoot.remotePathInput,
                    modalRoot.deviceIdInput,
                    modalRoot.thinClientInput,
                    modalRoot.autoSyncInput
                )
            }
        }
    }
}
