// PreferencesWorkflowTab.qml — 偏好设置：导入与外部编辑器标签页
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: workflowTab
    spacing: 8

    FileDialog {
        id: addEditorPicker
        title: "选择常用外部编辑器（如 Photoshop.exe）"
        nameFilters: ["应用程序 (*.exe)", "所有文件 (*)"]
        onAccepted: {
            const p = AssetContextController.normalizePathOrUrl(selectedFile.toString())
            if (p.length > 0) {
                AssetContextController.addExternalEditor("", p)
                AppShellController.showToast("已添加外部编辑器", "ok")
            }
        }
    }

    // 1. 默认导入模式
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: impModeRow.implicitHeight + 18
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: impModeRow
            anchors.fill: parent
            anchors.leftMargin: 12
            anchors.rightMargin: 12
            spacing: 10

            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 2

                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "默认拖入导入模式"
                    color: Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightRegular
                    elideRight: true
                }
                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: ImportController.importMode === "indexed"
                        ? "本地索引：仅记录原路径，零额外磁盘占用"
                        : "托管复制：将原图安全复制入库，支持跨设备增量同步"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            MButton {
                text: "本地索引"
                compact: true
                active: ImportController.importMode === "indexed"
                onClicked: ImportController.importMode = "indexed"
            }
            MButton {
                text: "托管复制"
                compact: true
                active: ImportController.importMode === "managed"
                onClicked: ImportController.importMode = "managed"
            }
        }
    }

    // 2. 重复文件策略
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: dupRow.implicitHeight + 18
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        RowLayout {
            id: dupRow
            anchors.fill: parent
            anchors.leftMargin: 12
            anchors.rightMargin: 12
            spacing: 10

            ColumnLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 2

                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "重复素材处理策略"
                    color: Theme.textBody
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightRegular
                    elideRight: true
                }
                MText {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    text: "基于 BLAKE3 内容指纹检测完全相同的文件"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }

            MButton {
                text: "跳过重复"
                compact: true
                active: ImportController.duplicatePolicy === "skip"
                onClicked: ImportController.duplicatePolicy = "skip"
            }
            MButton {
                text: "保留副本"
                compact: true
                active: ImportController.duplicatePolicy === "keep"
                onClicked: ImportController.duplicatePolicy = "keep"
            }
        }
    }

    // 3. 常用外部编辑器管理（右键「打开方式」直达）
    Rectangle {
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        implicitHeight: editorCardCol.implicitHeight + 20
        radius: Theme.radiusSm
        color: Theme.bgInput
        border.width: 1
        border.color: Theme.borderSubtle

        ColumnLayout {
            id: editorCardCol
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            anchors.margins: 12
            spacing: 8

            RowLayout {
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                spacing: 8

                ColumnLayout {
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    spacing: 2

                    MText {
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        text: "常用外部编辑器（右键「打开方式」）"
                        color: Theme.textBody
                        fontSize: Theme.fontSizeMd
                        fontWeight: Theme.weightRegular
                        elideRight: true
                    }
                    MText {
                        Layout.fillWidth: true
                        Layout.minimumWidth: 0
                        text: "配置 Photoshop / Krita / Affinity 等软件，右键一键直达编辑"
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                        elideRight: true
                    }
                }

                MButton {
                    text: "+ 添加编辑器..."
                    compact: true
                    onClicked: addEditorPicker.open()
                }
            }

            Repeater {
                model: AssetContextController.externalEditors
                delegate: Rectangle {
                    id: edRowCard
                    required property var modelData
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: 34
                    radius: Theme.radiusXs
                    color: Theme.bgChip
                    border.width: 1
                    border.color: Theme.borderSubtle

                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: 10
                        anchors.rightMargin: 6
                        spacing: 8

                        MText {
                            text: String(edRowCard.modelData.name)
                            color: Theme.textEmphasis
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightEmphasis
                        }

                        MText {
                            Layout.fillWidth: true
                            Layout.minimumWidth: 0
                            text: String(edRowCard.modelData.path)
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            elideRight: true
                        }

                        MIconButton {
                            iconText: "✕"
                            tooltipText: "从列表移除"
                            buttonSize: 22
                            danger: true
                            onClicked: AssetContextController.removeExternalEditor(String(edRowCard.modelData.path))
                        }
                    }
                }
            }

            MText {
                visible: AssetContextController.externalEditors.length === 0
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                text: "暂未配置外部编辑器，点击右上角按钮选择任意 .exe 程序"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
                wrap: true
            }
        }
    }
}
