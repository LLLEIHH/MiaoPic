// BatchExportModal.qml — MiaoPic v3 Rust 并行批量转码、缩放与模板重命名导出工作室
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

MModal {
    id: expModal

    title: "批量转码与模板导出工作室"
    dialogWidth: 540

    property var pendingAssetIds: []
    property string destDir: ""
    property string targetFormat: "webp" // "original" | "png" | "jpg" | "webp"
    property int quality: 90
    property int maxEdge: 0
    property string renamePattern: "{name}"

    function openForAssets(ids: var): void {
        if (!ids || ids.length === 0) {
            AppShellController.showToast("请先选择至少 1 项素材再执行批量导出", "info")
            return
        }
        expModal.pendingAssetIds = ids
        expModal.open = true
    }

    function previewFileName(): string {
        const ext = expModal.targetFormat === "original" ? "png" : expModal.targetFormat
        const pat = expModal.renamePattern.trim().length > 0 ? expModal.renamePattern.trim() : "{name}"
        return pat.replace("{name}", "concept_art")
            .replace("{w}", "3840")
            .replace("{h}", "2160")
            .replace("{index}", "001")
            .replace("{ext}", ext) + "." + ext
    }

    FolderDialog {
        id: destPicker
        title: "选择批量导出目标文件夹"
        onAccepted: expModal.destDir = StudioController.urlToLocalPath(selectedFolder)
    }

    // 1. 待导出数量与目标目录
    RowLayout {
        Layout.fillWidth: true
        spacing: 8
        MPill { label: "待导出 " + (expModal.pendingAssetIds ? expModal.pendingAssetIds.length : 0) + " 项"; active: true }
        MText {
            Layout.fillWidth: true
            text: expModal.destDir.length > 0 ? expModal.destDir : "尚未选择目标导出目录..."
            color: expModal.destDir.length > 0 ? Theme.textPrimary : Theme.textMuted
            fontSize: Theme.fontSizeXs
            elideRight: true
        }
        MButton { text: "选择目录..."; compact: true; onClicked: destPicker.open() }
    }

    Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

    // 2. 输出格式
    RowLayout {
        Layout.fillWidth: true
        spacing: 8
        MText { text: "输出格式"; color: Theme.textSecondary; fontSize: Theme.fontSizeSm }
        Item { Layout.fillWidth: true }
        Repeater {
            model: [
                { id: "original", label: "原格式" },
                { id: "webp", label: "WebP" },
                { id: "png", label: "PNG" },
                { id: "jpg", label: "JPEG" }
            ]
            delegate: MButton {
                required property var modelData
                text: String(modelData.label)
                compact: true
                active: expModal.targetFormat === String(modelData.id)
                onClicked: expModal.targetFormat = String(modelData.id)
            }
        }
    }

    // 3. 长边缩放（Lanczos3）
    RowLayout {
        Layout.fillWidth: true
        spacing: 8
        MText { text: "长边限制 (Lanczos3)"; color: Theme.textSecondary; fontSize: Theme.fontSizeSm }
        Item { Layout.fillWidth: true }
        Repeater {
            model: [
                { px: 0, label: "原尺寸" },
                { px: 3840, label: "4K" },
                { px: 2048, label: "2K" },
                { px: 1920, label: "1920px" },
                { px: 1024, label: "1024px" }
            ]
            delegate: MButton {
                required property var modelData
                text: String(modelData.label)
                compact: true
                active: expModal.maxEdge === Number(modelData.px)
                onClicked: expModal.maxEdge = Number(modelData.px)
            }
        }
    }

    // 4. 压缩质量（JPG / WebP）
    RowLayout {
        visible: expModal.targetFormat === "webp" || expModal.targetFormat === "jpg"
        Layout.fillWidth: true
        spacing: 8
        MText { text: "编码质量"; color: Theme.textSecondary; fontSize: Theme.fontSizeSm }
        Item { Layout.fillWidth: true }
        Repeater {
            model: [75, 85, 90, 96, 100]
            delegate: MButton {
                required property int modelData
                text: modelData + "%"
                compact: true
                active: expModal.quality === modelData
                onClicked: expModal.quality = modelData
            }
        }
    }

    // 5. 命名模板与实时预览
    ColumnLayout {
        Layout.fillWidth: true
        spacing: 6

        RowLayout {
            Layout.fillWidth: true
            spacing: 6
            MText { text: "命名模板"; color: Theme.textSecondary; fontSize: Theme.fontSizeSm }
            Item { Layout.fillWidth: true }
            Repeater {
                model: ["{name}", "{name}_{w}x{h}", "{index}_{name}"]
                delegate: MButton {
                    required property string modelData
                    text: modelData
                    compact: true
                    variant: "ghost"
                    onClicked: {
                        expModal.renamePattern = modelData
                    }
                }
            }
        }

        Rectangle {
            Layout.fillWidth: true
            implicitHeight: 32
            radius: Theme.radiusSm
            color: Theme.bgInputFocus
            border.width: 1
            border.color: Theme.borderStrong

            TextInput {
                id: patternInput
                anchors.fill: parent
                anchors.leftMargin: 8
                anchors.rightMargin: 8
                verticalAlignment: TextInput.AlignVCenter
                color: Theme.textBody
                selectionColor: Theme.textSelectionBg
                selectedTextColor: Theme.textSelectionFg
                selectByMouse: true
                font.family: Theme.fontMono
                font.pixelSize: Theme.fontSizeXs
                font.variableAxes: Theme.fontAxesRegular
                clip: true
                onTextEdited: expModal.renamePattern = text

                Binding {
                    target: patternInput
                    property: "text"
                    value: expModal.renamePattern
                    when: !patternInput.activeFocus
                    restoreMode: Binding.RestoreNone
                }
            }
        }

        Text {
            Layout.fillWidth: true
            text: "预览文件名：" + expModal.previewFileName() + "（支持 {name} {w} {h} {index} {ext}）"
            color: Theme.textMuted
            font.family: Theme.fontMono
            font.pixelSize: Theme.fontSizeXs
            elide: Text.ElideRight
        }
    }

    Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

    RowLayout {
        Layout.fillWidth: true
        spacing: 8

        MText {
            Layout.fillWidth: true
            text: StudioController.lastExportSummary
            color: Theme.textSecondary
            fontSize: Theme.fontSizeXs
            elideRight: true
        }

        MButton { text: "取消"; compact: true; variant: "ghost"; onClicked: expModal.closed() }

        MButton {
            text: StudioController.exportRunning ? "并行导出中..." : "开始高速导出"
            compact: true
            variant: "primary"
            enabled: !StudioController.exportRunning && expModal.destDir.length > 0 && expModal.pendingAssetIds.length > 0
            onClicked: {
                StudioController.runBatchExport(
                    expModal.pendingAssetIds,
                    expModal.destDir,
                    expModal.targetFormat,
                    expModal.quality,
                    expModal.maxEdge,
                    expModal.renamePattern
                )
            }
        }
    }
}
