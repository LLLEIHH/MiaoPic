// PreferencesWorkflowTab.qml — 偏好设置：导入与外部编辑器标签页
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: workflowTab
    spacing: 0

    FileDialog {
        id: addEditorPicker
        title: "选择外部编辑器"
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
    MSettingsRow {
        title: "默认导入方式"
        description: ImportController.importMode === "indexed"
            ? "仅记录原文件路径，不复制文件"
            : "复制原图入库，支持多设备同步"
        MOptionChipsRow {
            model: [
                { id: "indexed", label: "本地索引" },
                { id: "managed", label: "托管复制" }
            ]
            currentValue: ImportController.importMode
            onSelected: (v) => { ImportController.importMode = String(v) }
        }
    }

    // 2. 重复文件策略
    MSettingsRow {
        title: "重复文件"
        MOptionChipsRow {
            model: [
                { id: "skip", label: "跳过重复" },
                { id: "keep", label: "保留副本" }
            ]
            currentValue: ImportController.duplicatePolicy
            onSelected: (v) => { ImportController.duplicatePolicy = String(v) }
        }
    }

    // 3. 常用外部编辑器管理
    MSettingsRow {
        showDivider: false
        title: "外部编辑器"

        MButton {
            text: "添加…"
            variant: "ghost"
            compact: true
            pill: true
            onClicked: addEditorPicker.open()
        }

        footer: [
            Repeater {
                model: AssetContextController.externalEditors
                delegate: Rectangle {
                    id: edRowCard
                    required property var modelData
                    Layout.fillWidth: true
                    Layout.minimumWidth: 0
                    implicitHeight: 40
                    radius: Theme.radiusSm
                    color: edRowHover.hovered ? Theme.bgHover : "transparent"
                    border.width: 0

                    Behavior on color { ColorAnimation { duration: Theme.animMicro } }
                    HoverHandler { id: edRowHover }

                    RowLayout {
                        anchors { fill: parent; leftMargin: 10; rightMargin: 6 }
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
                            iconName: "close"
                            iconSize: 12
                            tooltipText: "移除"
                            buttonSize: 24
                            circular: true
                            danger: true
                            onClicked: AssetContextController.removeExternalEditor(String(edRowCard.modelData.path))
                        }
                    }
                }
            },
            MText {
                visible: AssetContextController.externalEditors.length === 0
                Layout.fillWidth: true
                Layout.minimumWidth: 0
                text: "暂未添加外部编辑器"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
                wrap: true
            }
        ]
    }
}
