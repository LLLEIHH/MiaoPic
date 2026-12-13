// ConvertFormatModal.qml — 软件内置图片格式转换、质量控制、HDR→SDR 与三模式保存弹窗（Monolith Glass）
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

MModal {
    id: cvtModal

    property var assetIds: []
    property string targetFormat: "webp"
    property int quality: 88
    property bool lossless: false
    property int maxEdge: 0
    property bool hdrToSdr: true
    property string toneMap: "auto"
    property real exposureEv: 0.0
    property string targetColorSpace: "srgb" // "srgb" | "display_p3" | "cmyk"
    property bool stripMetadata: true
    property string saveMode: "same_dir" // "same_dir" | "save_as" | "overwrite"
    property string saveAsDir: ""
    property string customFileName: ""
    property string originalStem: ""
    property bool confirmStep: false
    property bool autoSubmitAfterPick: false
    property bool showHdrOptions: false
    property int hdrAssetCount: 0
    property string validationError: ""

    readonly property int assetCount: assetIds ? assetIds.length : 0
    readonly property bool isSingle: assetCount === 1
    readonly property bool canWrite: !LibraryController.readOnly
    readonly property bool supportsQuality: ["webp", "jpg", "ultrahdr", "avif", "ico"].indexOf(targetFormat) >= 0
    readonly property bool supportsCmyk: ["jpg", "tiff"].indexOf(targetFormat) >= 0
    readonly property bool isWebp: targetFormat === "webp"
    readonly property string targetFileExt: targetFormat === "ultrahdr" ? "jpg" : targetFormat
    readonly property var formatNames: ({ webp: "WebP", jpg: "JPEG (.jpg)", ultrahdr: "UltraHDR JPEG", png: "PNG", bmp: "BMP", tiff: "TIFF", gif: "GIF", avif: "AVIF", ico: "ICO 图标" })
    readonly property var losslessHints: ({
        png: "PNG 采用无损编码，将保留原始像素清晰度与透明通道。",
        tiff: "TIFF 采用无损编码，支持透明通道与归档打印。",
        bmp: "BMP 为无压缩位图，透明区域将以白色填充。"
    })

    title: cvtModal.confirmStep ? "二次确认：覆盖原图文件" : ("转换格式 · " + formatDisplayName(cvtModal.targetFormat))
    dialogWidth: 536

    function formatDisplayName(fmt: string): string { return cvtModal.formatNames[fmt] || fmt.toUpperCase() }

    function extractStem(fileName: string): string {
        const t = fileName ? fileName.trim() : ""
        const dot = t.lastIndexOf(".")
        return dot > 0 ? t.slice(0, dot) : t
    }

    function toFileUrl(path: string): string { return "file:///" + path.replace(/\\/g, "/").replace(/^\/+/, "") }

    function splitPickedFilePath(fullPath: string): void {
        const norm = fullPath.replace(/\\/g, "/")
        const slash = norm.lastIndexOf("/")
        if (slash < 0) { cvtModal.customFileName = extractStem(norm); return }
        cvtModal.saveAsDir = slash > 0 ? norm.slice(0, slash) : "/"
        const base = norm.slice(slash + 1), dot = base.lastIndexOf(".")
        const known = ["webp", "jpg", "jpeg", "png", "bmp", "tif", "tiff", "gif", "avif", "heic", "heif", "jxl", "ico"]
        cvtModal.customFileName = (dot > 0 && known.indexOf(base.slice(dot + 1).toLowerCase()) >= 0) ? base.slice(0, dot) : base
    }

    function resolvedSaveAsOutputPath(): string {
        const dir = cvtModal.saveAsDir.trim().replace(/[\\/]+$/, "")
        if (dir.length === 0 || !cvtModal.isSingle) return dir
        const stem = cvtModal.customFileName.trim().replace(/[\\/:*?"<>|]/g, "_").replace(/[. ]+$/, "").trim()
        if (stem.length === 0) return dir
        const suffix = "." + cvtModal.targetFileExt
        return dir + "/" + (stem.toLowerCase().endsWith(suffix.toLowerCase()) ? stem : (stem + suffix))
    }

    function openForAssets(ids: var, fmt: string): void {
        if (!ids || ids.length === 0) return
        cvtModal.assetIds = ids
        cvtModal.targetFormat = fmt && fmt.length > 0 ? fmt.toLowerCase() : "webp"
        cvtModal.confirmStep = false
        cvtModal.autoSubmitAfterPick = false
        cvtModal.validationError = ""
        cvtModal.saveAsDir = ""
        cvtModal.originalStem = ""
        cvtModal.customFileName = ""
        if (cvtModal.targetColorSpace === "cmyk" && !cvtModal.supportsCmyk) cvtModal.targetColorSpace = "srgb"
        if (cvtModal.saveMode === "overwrite" && !cvtModal.canWrite) cvtModal.saveMode = "same_dir"

        let hdrCount = 0
        for (let i = 0; i < ids.length; ++i) {
            const m = LibraryController.assetById(String(ids[i]))
            if (i === 0 && ids.length === 1 && m && m.fileName) {
                cvtModal.originalStem = cvtModal.extractStem(String(m.fileName))
                cvtModal.customFileName = cvtModal.originalStem
            }
            if (m && m.hdrType && String(m.hdrType) !== "none" && String(m.hdrType) !== "") hdrCount += 1
        }
        cvtModal.hdrAssetCount = hdrCount
        cvtModal.showHdrOptions = hdrCount > 0
        cvtModal.open = true
    }

    function seedFolderDialog(picker: var): void {
        const firstId = cvtModal.assetCount > 0 ? String(cvtModal.assetIds[0]) : ""
        if (cvtModal.saveAsDir.trim().length > 0) picker.currentFolder = toFileUrl(cvtModal.saveAsDir)
        else if (firstId.length > 0) {
            const u = AssetContextController.parentFolderUrlOfAsset(firstId)
            if (u.toString().length > 0) picker.currentFolder = u
        }
    }

    function openSaveAsPicker(autoSubmit: bool): void {
        cvtModal.autoSubmitAfterPick = autoSubmit
        if (cvtModal.isSingle) {
            seedFolderDialog(saveFilePicker)
            const firstId = cvtModal.assetCount > 0 ? String(cvtModal.assetIds[0]) : ""
            if (cvtModal.saveAsDir.trim().length > 0) {
                const outPreview = cvtModal.resolvedSaveAsOutputPath()
                if (outPreview.length > 0) saveFilePicker.selectedFile = toFileUrl(outPreview)
            } else if (firstId.length > 0) {
                const suggested = AssetContextController.suggestedSaveFileUrl(firstId, cvtModal.targetFormat)
                if (suggested.toString().length > 0) saveFilePicker.selectedFile = suggested
            }
            saveFilePicker.open()
        } else {
            seedFolderDialog(saveFolderPicker)
            saveFolderPicker.open()
        }
    }

    function openSaveFolderOnly(): void {
        cvtModal.autoSubmitAfterPick = false
        seedFolderDialog(saveFolderPicker)
        saveFolderPicker.open()
    }

    function affectedPreviewLines(): var {
        const lines = [], fmtUpper = cvtModal.targetFormat.toUpperCase(), limit = Math.min(5, cvtModal.assetCount)
        for (let i = 0; i < limit; ++i) {
            const m = LibraryController.assetById(String(cvtModal.assetIds[i]))
            if (m && m.fileName) lines.push("• " + String(m.fileName) + "  (" + (m.ext ? String(m.ext).toUpperCase() : "") + " → " + fmtUpper + ")")
        }
        if (cvtModal.assetCount > limit) lines.push("• … 以及其余 " + (cvtModal.assetCount - limit) + " 张图片")
        return lines
    }

    function handlePrimaryAction(): void {
        cvtModal.validationError = ""
        if (cvtModal.saveMode === "save_as" && cvtModal.saveAsDir.trim().length === 0) { cvtModal.openSaveAsPicker(true); return }
        if (cvtModal.saveMode === "overwrite") { cvtModal.confirmStep = true; return }
        submitConversion(false)
    }

    function submitConversion(overwriteConfirmed: bool): void {
        const opts = {
            format: cvtModal.targetFormat, quality: cvtModal.quality,
            lossless: cvtModal.isWebp && cvtModal.lossless, maxEdge: cvtModal.maxEdge,
            hdrToSdr: cvtModal.hdrToSdr, toneMap: cvtModal.toneMap, exposureEv: cvtModal.exposureEv,
            colorSpace: cvtModal.targetColorSpace, stripMetadata: cvtModal.stripMetadata,
            saveMode: cvtModal.saveMode,
            outputPath: cvtModal.saveMode === "save_as" ? cvtModal.resolvedSaveAsOutputPath() : "",
            overwriteConfirmed: overwriteConfirmed
        }
        const ids = cvtModal.assetIds
        cvtModal.open = false
        cvtModal.confirmStep = false
        AssetContextController.convertAssetsFormat(ids, opts)
    }

    function finishPickedPath(): void {
        cvtModal.validationError = ""
        if (cvtModal.autoSubmitAfterPick) { cvtModal.autoSubmitAfterPick = false; cvtModal.submitConversion(false) }
    }

    FileDialog {
        id: saveFilePicker
        title: "另存为图片文件"
        fileMode: FileDialog.SaveFile
        defaultSuffix: cvtModal.targetFileExt
        nameFilters: [cvtModal.formatDisplayName(cvtModal.targetFormat) + " (*." + cvtModal.targetFileExt + ")", "所有文件 (*)"]
        onAccepted: {
            const p = AssetContextController.normalizePathOrUrl(selectedFile.toString())
            if (p.length > 0) { cvtModal.splitPickedFilePath(p); cvtModal.finishPickedPath() }
        }
        onRejected: cvtModal.autoSubmitAfterPick = false
    }

    FolderDialog {
        id: saveFolderPicker
        title: "选择另存为目标文件夹"
        onAccepted: {
            const p = AssetContextController.normalizePathOrUrl(selectedFolder.toString())
            if (p.length > 0) { cvtModal.saveAsDir = p; cvtModal.finishPickedPath() }
        }
        onRejected: cvtModal.autoSubmitAfterPick = false
    }

    // ═══ 步骤 1：格式、质量、HDR→SDR 与保存方式配置 ═══
    ColumnLayout {
        visible: !cvtModal.confirmStep
        Layout.fillWidth: true
        spacing: 12

        RowLayout {
            Layout.fillWidth: true; spacing: 6
            MPill { label: "共 " + cvtModal.assetCount + " 张"; active: true }
            MPill { visible: cvtModal.hdrAssetCount > 0; label: "含 " + cvtModal.hdrAssetCount + " 张 HDR"; active: true }
            Item { Layout.fillWidth: true }
            MText { text: "目标：" + cvtModal.formatDisplayName(cvtModal.targetFormat); color: Theme.textSecondary; fontSize: Theme.fontSizeXs; fontWeight: Theme.weightEmphasis }
        }

        // 1. 质量控制区
        ColumnLayout {
            Layout.fillWidth: true; spacing: 8

            GlassSliderRow {
                visible: cvtModal.supportsQuality
                Layout.fillWidth: true
                label: "编码质量"
                valueText: (cvtModal.isWebp && cvtModal.lossless) ? "无损" : (cvtModal.quality + "%")
                minValue: 1; maxValue: 100; stepSize: 1; value: cvtModal.quality
                showSteppers: true; writable: !(cvtModal.isWebp && cvtModal.lossless)
                onValuePreviewed: (v) => cvtModal.quality = Math.round(v)
                onValueStepped: (v) => cvtModal.quality = Math.round(v)
            }

            RowLayout {
                visible: cvtModal.supportsQuality
                Layout.fillWidth: true; spacing: 6

                MOptionChipsRow {
                    model: [75, 85, 90, 95, 100]
                    labelSuffix: "%"
                    itemsEnabled: !(cvtModal.isWebp && cvtModal.lossless)
                    currentValue: (cvtModal.isWebp && cvtModal.lossless) ? -1 : cvtModal.quality
                    onSelected: (v) => cvtModal.quality = Number(v)
                }
                Item { Layout.fillWidth: true }
                MButton {
                    visible: cvtModal.isWebp; compact: true; active: cvtModal.lossless
                    text: cvtModal.lossless ? "✓ 无损压缩" : "无损压缩"
                    onClicked: cvtModal.lossless = !cvtModal.lossless
                }
            }

            MText {
                visible: !cvtModal.supportsQuality
                Layout.fillWidth: true
                text: cvtModal.losslessHints[cvtModal.targetFormat] || "GIF 自动量化为 256 色调色板输出。"
                color: Theme.textSecondary; fontSize: Theme.fontSizeXs; wrap: true
            }
        }

        // 2. 长边限制与目标色域 / 隐私清洗
        RowLayout {
            Layout.fillWidth: true; spacing: 6
            MText { text: "尺寸限制"; color: Theme.textSecondary; fontSize: Theme.fontSizeSm }
            Item { Layout.fillWidth: true }
            MOptionChipsRow {
                model: [{ px: 0, label: "原尺寸" }, { px: 3840, label: "4K" }, { px: 2048, label: "2K" }, { px: 1920, label: "1920px" }, { px: 1024, label: "1024px" }]
                currentValue: cvtModal.maxEdge
                onSelected: (v) => cvtModal.maxEdge = Number(v)
            }
        }

        RowLayout {
            Layout.fillWidth: true; spacing: 6
            MText { text: "导出色域"; color: Theme.textSecondary; fontSize: Theme.fontSizeSm }
            Item { Layout.fillWidth: true }
            MOptionChipsRow {
                model: [
                    { id: "srgb", label: "sRGB" },
                    { id: "display_p3", label: "Display P3" },
                    { id: "cmyk", label: "CMYK", enabled: cvtModal.supportsCmyk }
                ]
                currentValue: cvtModal.targetColorSpace
                onSelected: (v) => cvtModal.targetColorSpace = String(v)
            }
            MButton {
                compact: true; active: cvtModal.stripMetadata
                text: cvtModal.stripMetadata ? "✓ 隐私清洗" : "保留元数据"
                onClicked: cvtModal.stripMetadata = !cvtModal.stripMetadata
            }
        }

        Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

        // 3. HDR 转 SDR 色调映射控制
        ColumnLayout {
            Layout.fillWidth: true; spacing: 8

            RowLayout {
                Layout.fillWidth: true; spacing: 8
                MText { text: "HDR 转 SDR 色调映射"; color: Theme.textPrimary; fontSize: Theme.fontSizeSm; fontWeight: Theme.weightEmphasis }
                MButton { compact: true; variant: "ghost"; text: cvtModal.showHdrOptions ? "收起选项" : "展开算子/EV"; onClicked: cvtModal.showHdrOptions = !cvtModal.showHdrOptions }
                Item { Layout.fillWidth: true }
                MButton { compact: true; active: cvtModal.hdrToSdr; text: cvtModal.hdrToSdr ? "自动开启" : "已关闭"; onClicked: cvtModal.hdrToSdr = !cvtModal.hdrToSdr }
            }

            ColumnLayout {
                visible: cvtModal.showHdrOptions && cvtModal.hdrToSdr
                Layout.fillWidth: true; spacing: 6

                RowLayout {
                    Layout.fillWidth: true; spacing: 6
                    MText { text: "映射算子"; color: Theme.textSecondary; fontSize: Theme.fontSizeXs }
                    Item { Layout.fillWidth: true }
                    MOptionChipsRow {
                        model: [{ id: "auto", label: "自动最优" }, { id: "agx", label: "AgX" }, { id: "bt2390", label: "BT.2390" }, { id: "aces", label: "ACES" }, { id: "reinhard", label: "Reinhard" }]
                        currentValue: cvtModal.toneMap
                        onSelected: (v) => cvtModal.toneMap = String(v)
                    }
                }

                GlassSliderRow {
                    Layout.fillWidth: true; label: "HDR 曝光补偿 (EV)"
                    valueText: (cvtModal.exposureEv > 0 ? "+" : "") + cvtModal.exposureEv.toFixed(2) + " EV"
                    minValue: -3.0; maxValue: 3.0; stepSize: 0.25; value: cvtModal.exposureEv
                    onValuePreviewed: (v) => cvtModal.exposureEv = Math.round(v * 4) / 4
                }
            }
        }

        Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

        // 4. 保存方式选择
        ColumnLayout {
            Layout.fillWidth: true; spacing: 8

            RowLayout {
                Layout.fillWidth: true; spacing: 8
                MText { text: "保存方式"; color: Theme.textPrimary; fontSize: Theme.fontSizeSm; fontWeight: Theme.weightEmphasis }
                Item { Layout.fillWidth: true }
                MOptionChipsRow {
                    model: [
                        { id: "same_dir", label: "保存到原图目录" },
                        { id: "save_as", label: "另存为..." },
                        { id: "overwrite", label: "覆盖原图", danger: true, enabled: cvtModal.canWrite }
                    ]
                    currentValue: cvtModal.saveMode
                    onSelected: (v) => {
                        const mode = String(v)
                        cvtModal.saveMode = mode
                        cvtModal.validationError = ""
                        if (mode === "save_as" && cvtModal.saveAsDir.trim().length === 0) cvtModal.openSaveAsPicker(false)
                    }
                }
            }

            MText {
                visible: cvtModal.saveMode === "same_dir"; Layout.fillWidth: true
                text: "转换后的文件将保留原文件名保存在原图所在文件夹，若遇同名自动追加序号避免覆盖原图。"
                color: Theme.textMuted; fontSize: Theme.fontSizeXs; wrap: true
            }

            ColumnLayout {
                visible: cvtModal.saveMode === "save_as"
                Layout.fillWidth: true; spacing: 6

                RowLayout {
                    Layout.fillWidth: true; spacing: 6
                    Rectangle {
                        Layout.fillWidth: true; implicitHeight: 30; radius: Theme.radiusSm; color: Theme.bgInputFocus
                        border.width: 1; border.color: cvtModal.saveAsDir.length > 0 ? Theme.accent : Theme.borderSubtle
                        MText {
                            anchors { fill: parent; leftMargin: 8; rightMargin: 8 }
                            text: cvtModal.saveAsDir.length > 0 ? cvtModal.saveAsDir
                                : (cvtModal.isSingle ? "未选择保存目录（点右侧按钮或直接点下方转换选择）" : "未选择目标文件夹...")
                            color: cvtModal.saveAsDir.length > 0 ? Theme.textPrimary : Theme.textMuted
                            fontSize: Theme.fontSizeXs; elideRight: true
                        }
                    }
                    MButton { visible: cvtModal.isSingle; compact: true; text: "选文件..."; onClicked: cvtModal.openSaveAsPicker(false) }
                    MButton { compact: true; text: cvtModal.isSingle ? "选目录..." : "选择目录..."; onClicked: cvtModal.openSaveFolderOnly() }
                }

                RowLayout {
                    visible: cvtModal.isSingle; Layout.fillWidth: true; spacing: 6
                    MText { text: "文件名"; color: Theme.textSecondary; fontSize: Theme.fontSizeXs }
                    MTextField {
                        id: customNameInput
                        bgColor: Theme.bgInputFocus
                        fontSize: Theme.fontSizeXs
                        placeholder: cvtModal.originalStem.length > 0 ? ("留空则保留原名：" + cvtModal.originalStem) : "留空则保留原文件名"
                        onEdited: (txt) => cvtModal.customFileName = txt
                        Binding {
                            target: customNameInput
                            property: "text"
                            value: cvtModal.customFileName
                            when: !customNameInput.inputFocused
                            restoreMode: Binding.RestoreNone
                        }
                    }
                    MPill { label: "." + cvtModal.targetFileExt; active: false }
                }

                MText {
                    visible: !cvtModal.isSingle; Layout.fillWidth: true
                    text: "批量另存为将自动为每张图片保留各自的原文件名，若遇同名自动追加序号。"
                    color: Theme.textMuted; fontSize: Theme.fontSizeXs; wrap: true
                }
            }

            MWarningCard {
                visible: cvtModal.saveMode === "overwrite"
                cardPadding: 6
                bullets: [{ text: "注意：覆盖原图将直接替换磁盘原文件并同步素材库记录，点击下方按钮将进入二次确认。", danger: true }]
            }
        }

        MText { visible: cvtModal.validationError.length > 0; Layout.fillWidth: true; text: cvtModal.validationError; color: Theme.statusError; fontSize: Theme.fontSizeXs; wrap: true }

        RowLayout {
            Layout.fillWidth: true; spacing: 8
            Item { Layout.fillWidth: true }
            MButton { text: "取消"; variant: "ghost"; onClicked: cvtModal.open = false }
            MButton {
                enabled: !AssetContextController.busy
                variant: cvtModal.saveMode === "overwrite" ? "danger" : "primary"
                text: cvtModal.saveMode === "overwrite" ? "下一步（二次确认）"
                    : (cvtModal.saveMode === "save_as" && cvtModal.saveAsDir.length === 0 ? "选择路径并转换..." : "开始转换")
                onClicked: cvtModal.handlePrimaryAction()
            }
        }
    }

    // ═══ 步骤 2：覆盖原图高危二次确认 ═══
    ColumnLayout {
        visible: cvtModal.confirmStep
        Layout.fillWidth: true; spacing: 12

        MWarningCard {
            heading: "确认永久覆盖磁盘上的原图文件？"
            bodyText: "即将以 " + cvtModal.formatDisplayName(cvtModal.targetFormat)
                + " 替换以下原始图像（若扩展名变化，旧后缀文件将被删除并同步更新素材库记录），该操作不可撤销。"
            previewHeader: "受影响素材（共 " + cvtModal.assetCount + " 张）："
            previewLines: cvtModal.confirmStep ? cvtModal.affectedPreviewLines() : []
        }

        RowLayout {
            Layout.fillWidth: true; spacing: 8
            Item { Layout.fillWidth: true }
            MButton { text: "返回修改"; variant: "ghost"; onClicked: cvtModal.confirmStep = false }
            MButton { enabled: !AssetContextController.busy; text: "确认覆盖原图并转换"; variant: "danger"; onClicked: cvtModal.submitConversion(true) }
        }
    }
}
