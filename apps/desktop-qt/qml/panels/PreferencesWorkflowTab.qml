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
    MSettingsRow {
        title: "默认拖入导入模式"
        description: ImportController.importMode === "indexed"
            ? "本地索引：仅记录原路径，零额外磁盘占用"
            : "托管复制：将原图安全复制入库，支持跨设备增量同步"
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
        title: "重复素材处理策略"
        description: "基于 BLAKE3 内容指纹检测完全相同的文件"
        MOptionChipsRow {
            model: [
                { id: "skip", label: "跳过重复" },
                { id: "keep", label: "保留副本" }
            ]
            currentValue: ImportController.duplicatePolicy
            onSelected: (v) => { ImportController.duplicatePolicy = String(v) }
        }
    }

    // 3. 常用外部编辑器管理（右键「打开方式」直达）
    MSettingsRow {
        title: "常用外部编辑器（右键「打开方式」）"
        description: "配置 Photoshop / Krita / Affinity 等软件，右键一键直达编辑"

        MButton {
            text: "+ 添加编辑器..."
            compact: true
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
                    implicitHeight: 34
                    radius: Theme.radiusXs
                    color: "transparent"
                    border.width: 1
                    border.color: Theme.isDark ? "#24FFFFFF" : "#1F0F172A"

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
                            iconText: "✕"
                            tooltipText: "从列表移除"
                            buttonSize: 22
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
                text: "暂未配置外部编辑器，点击右上角按钮选择任意 .exe 程序"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
                wrap: true
            }
        ]
    }
}
