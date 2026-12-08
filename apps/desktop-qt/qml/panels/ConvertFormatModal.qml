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
    readonly property bool supportsQuality: targetFormat === "webp" || targetFormat === "jpg"
        || targetFormat === "avif" || targetFormat === "ico"
    readonly property bool isWebp: targetFormat === "webp"

    title: cvtModal.confirmStep
        ? "二次确认：覆盖原图文件"
        : ("转换格式 · " + formatDisplayName(cvtModal.targetFormat))
    dialogWidth: 536

    function formatDisplayName(fmt: string): string {
        if (fmt === "webp") return "WebP"
        if (fmt === "jpg") return "JPEG (.jpg)"
        if (fmt === "png") return "PNG"
        if (fmt === "bmp") return "BMP"
        if (fmt === "tiff") return "TIFF"
        if (fmt === "gif") return "GIF"
        if (fmt === "avif") return "AVIF"
        if (fmt === "ico") return "ICO 图标"
        return fmt.toUpperCase()
    }

    function extractStem(fileName: string): string {
        const trimmed = fileName ? fileName.trim() : ""
        if (trimmed.length === 0) return ""
        const dot = trimmed.lastIndexOf(".")
        return dot > 0 ? trimmed.slice(0, dot) : trimmed
    }

    function splitPickedFilePath(fullPath: string): void {
        const norm = fullPath.replace(/\\/g, "/")
        const slash = norm.lastIndexOf("/")
        if (slash < 0) {
            cvtModal.customFileName = extractStem(norm)
            return
        }
        const dirPart = norm.slice(0, slash)
        const basePart = norm.slice(slash + 1)
        cvtModal.saveAsDir = dirPart.length > 0 ? dirPart : "/"
        const dot = basePart.lastIndexOf(".")
        if (dot > 0) {
            const extLower = basePart.slice(dot + 1).toLowerCase()
            const knownExts = ["webp", "jpg", "jpeg", "png", "bmp", "tif", "tiff", "gif", "avif", "heic", "heif", "jxl", "ico"]
            cvtModal.customFileName = knownExts.indexOf(extLower) >= 0 ? basePart.slice(0, dot) : basePart
        } else {
            cvtModal.customFileName = basePart
        }
    }

    function resolvedSaveAsOutputPath(): string {
        const dir = cvtModal.saveAsDir.trim().replace(/[\\/]+$/, "")
        if (dir.length === 0) return ""
        if (!cvtModal.isSingle) {
            return dir
        }
        let stem = cvtModal.customFileName.trim()
        if (stem.length === 0) {
            return dir
        }
        stem = stem.replace(/[\\/:*?"<>|]/g, "_").replace(/[. ]+$/, "").trim()
        if (stem.length === 0) {
            return dir
        }
        const suffix = "." + cvtModal.targetFormat
        if (stem.toLowerCase().endsWith(suffix.toLowerCase())) {
            return dir + "/" + stem
        }
        return dir + "/" + stem + suffix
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
        if (cvtModal.saveMode === "overwrite" && !cvtModal.canWrite) {
            cvtModal.saveMode = "same_dir"
        }

        // 检测所选素材中是否包含 HDR 图像，若有则自动展开 HDR→SDR 参数区；单图时预填原始文件名
        let hdrCount = 0
        for (let i = 0; i < ids.length; ++i) {
            const m = LibraryController.assetById(String(ids[i]))
            if (i === 0 && ids.length === 1 && m && m.fileName) {
                const stem = cvtModal.extractStem(String(m.fileName))
                cvtModal.originalStem = stem
                cvtModal.customFileName = stem
            }
            if (m && m.hdrType && String(m.hdrType) !== "none" && String(m.hdrType) !== "") {
                hdrCount += 1
            }
        }
        cvtModal.hdrAssetCount = hdrCount
        cvtModal.showHdrOptions = hdrCount > 0
        cvtModal.open = true
    }

    function openSaveAsPicker(autoSubmit: bool): void {
        cvtModal.autoSubmitAfterPick = autoSubmit
        const firstId = cvtModal.assetCount > 0 ? String(cvtModal.assetIds[0]) : ""
        if (cvtModal.isSingle) {
            if (cvtModal.saveAsDir.trim().length > 0) {
                const dirUrl = "file:///" + cvtModal.saveAsDir.replace(/\\/g, "/").replace(/^\/+/, "")
                saveFilePicker.currentFolder = dirUrl
                const outPreview = cvtModal.resolvedSaveAsOutputPath()
                if (outPreview.length > 0) {
                    saveFilePicker.selectedFile = "file:///" + outPreview.replace(/\\/g, "/").replace(/^\/+/, "")
                }
            } else if (firstId.length > 0) {
                const folderUrl = AssetContextController.parentFolderUrlOfAsset(firstId)
                if (folderUrl.toString().length > 0) {
                    saveFilePicker.currentFolder = folderUrl
                }
                const suggested = AssetContextController.suggestedSaveFileUrl(firstId, cvtModal.targetFormat)
                if (suggested.toString().length > 0) {
                    saveFilePicker.selectedFile = suggested
                }
            }
            saveFilePicker.open()
        } else {
            if (firstId.length > 0) {
                const folderUrl = AssetContextController.parentFolderUrlOfAsset(firstId)
                if (folderUrl.toString().length > 0) {
                    saveFolderPicker.currentFolder = folderUrl
                }
            }
            saveFolderPicker.open()
        }
    }

    function openSaveFolderOnly(): void {
        cvtModal.autoSubmitAfterPick = false
        const firstId = cvtModal.assetCount > 0 ? String(cvtModal.assetIds[0]) : ""
        if (cvtModal.saveAsDir.trim().length > 0) {
            saveFolderPicker.currentFolder = "file:///" + cvtModal.saveAsDir.replace(/\\/g, "/").replace(/^\/+/, "")
        } else if (firstId.length > 0) {
            const folderUrl = AssetContextController.parentFolderUrlOfAsset(firstId)
            if (folderUrl.toString().length > 0) {
                saveFolderPicker.currentFolder = folderUrl
            }
        }
        saveFolderPicker.open()
    }

    function affectedPreviewLines(): var {
        const lines = []
        const fmtUpper = cvtModal.targetFormat.toUpperCase()
        const limit = Math.min(5, cvtModal.assetCount)
        for (let i = 0; i < limit; ++i) {
            const m = LibraryController.assetById(String(cvtModal.assetIds[i]))
            if (m && m.fileName) {
                const srcExt = m.ext ? String(m.ext).toUpperCase() : ""
                lines.push("• " + String(m.fileName) + "  (" + srcExt + " → " + fmtUpper + ")")
            }
        }
        if (cvtModal.assetCount > limit) {
            lines.push("• … 以及其余 " + (cvtModal.assetCount - limit) + " 张图片")
        }
        return lines
    }

    function handlePrimaryAction(): void {
        cvtModal.validationError = ""
        if (cvtModal.saveMode === "save_as") {
            if (cvtModal.saveAsDir.trim().length === 0) {
                // 未选路径时直接拉起系统文件/目录选择框，选完自动执行，彻底杜绝“另存为未选路径”
                cvtModal.openSaveAsPicker(true)
                return
            }
            submitConversion(false)
            return
        }
        if (cvtModal.saveMode === "overwrite") {
            cvtModal.confirmStep = true
            return
        }
        submitConversion(false)
    }

    function submitConversion(overwriteConfirmed: bool): void {
        const opts = {
            format: cvtModal.targetFormat,
            quality: cvtModal.quality,
            lossless: cvtModal.isWebp && cvtModal.lossless,
            maxEdge: cvtModal.maxEdge,
            hdrToSdr: cvtModal.hdrToSdr,
            toneMap: cvtModal.toneMap,
            exposureEv: cvtModal.exposureEv,
            saveMode: cvtModal.saveMode,
            outputPath: cvtModal.saveMode === "save_as" ? cvtModal.resolvedSaveAsOutputPath() : "",
            overwriteConfirmed: overwriteConfirmed
        }
        const ids = cvtModal.assetIds
        cvtModal.open = false
        cvtModal.confirmStep = false
        AssetContextController.convertAssetsFormat(ids, opts)
    }

    FileDialog {
        id: saveFilePicker
        title: "另存为图片文件"
        fileMode: FileDialog.SaveFile
        defaultSuffix: cvtModal.targetFormat
        nameFilters: [
            cvtModal.formatDisplayName(cvtModal.targetFormat) + " (*." + cvtModal.targetFormat + ")",
            "所有文件 (*)"
        ]
        onAccepted: {
            const p = AssetContextController.normalizePathOrUrl(selectedFile.toString())
            if (p.length > 0) {
                cvtModal.splitPickedFilePath(p)
                cvtModal.validationError = ""
                if (cvtModal.autoSubmitAfterPick) {
                    cvtModal.autoSubmitAfterPick = false
                    cvtModal.submitConversion(false)
                }
            }
        }
        onRejected: cvtModal.autoSubmitAfterPick = false
    }

    FolderDialog {
        id: saveFolderPicker
        title: "选择另存为目标文件夹"
        onAccepted: {
            const p = AssetContextController.normalizePathOrUrl(selectedFolder.toString())
            if (p.length > 0) {
                cvtModal.saveAsDir = p
                cvtModal.validationError = ""
                if (cvtModal.autoSubmitAfterPick) {
                    cvtModal.autoSubmitAfterPick = false
                    cvtModal.submitConversion(false)
                }
            }
        }
        onRejected: cvtModal.autoSubmitAfterPick = false
    }

    // ═══ 步骤 1：格式、质量、HDR→SDR 与保存方式配置 ═══
    ColumnLayout {
        visible: !cvtModal.confirmStep
        Layout.fillWidth: true
        spacing: 12

        // 顶部状态与快捷格式切换
        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            MPill { label: "共 " + cvtModal.assetCount + " 张"; active: true }
            MPill {
                visible: cvtModal.hdrAssetCount > 0
                label: "含 " + cvtModal.hdrAssetCount + " 张 HDR"
                active: true
            }

            Item { Layout.fillWidth: true }

            MText {
                text: "目标：" + cvtModal.formatDisplayName(cvtModal.targetFormat)
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
                fontWeight: Theme.weightEmphasis
            }
        }

        // 1. 质量控制区（支持质量格式展示滑块+快捷档位；无损格式展示简洁提示）
        ColumnLayout {
            Layout.fillWidth: true
            spacing: 8

            GlassSliderRow {
                visible: cvtModal.supportsQuality
                Layout.fillWidth: true
                label: "编码质量"
                valueText: (cvtModal.isWebp && cvtModal.lossless) ? "无损" : (cvtModal.quality + "%")
                minValue: 1
                maxValue: 100
                stepSize: 1
                value: cvtModal.quality
                showSteppers: true
                writable: !(cvtModal.isWebp && cvtModal.lossless)
                onValuePreviewed: (v) => cvtModal.quality = Math.round(v)
                onValueStepped: (v) => cvtModal.quality = Math.round(v)
            }

            RowLayout {
                visible: cvtModal.supportsQuality
                Layout.fillWidth: true
                spacing: 6

                Repeater {
                    model: [75, 85, 90, 95, 100]
                    delegate: MButton {
                        required property int modelData
                        compact: true
                        enabled: !(cvtModal.isWebp && cvtModal.lossless)
                        active: !(cvtModal.isWebp && cvtModal.lossless) && cvtModal.quality === modelData
                        text: modelData + "%"
                        onClicked: cvtModal.quality = modelData
                    }
                }

                Item { Layout.fillWidth: true }

                MButton {
                    visible: cvtModal.isWebp
                    compact: true
                    active: cvtModal.lossless
                    text: cvtModal.lossless ? "✓ 无损压缩" : "无损压缩"
                    onClicked: cvtModal.lossless = !cvtModal.lossless
                }
            }

            MText {
                visible: !cvtModal.supportsQuality
                Layout.fillWidth: true
                text: cvtModal.targetFormat === "png"
                    ? "PNG 采用无损编码，将保留原始像素清晰度与透明通道。"
                    : (cvtModal.targetFormat === "tiff"
                        ? "TIFF 采用无损编码，支持透明通道与归档打印。"
                        : (cvtModal.targetFormat === "bmp"
                            ? "BMP 为无压缩位图，透明区域将以白色填充。"
                            : "GIF 自动量化为 256 色调色板输出。"))
                color: Theme.textSecondary
                fontSize: Theme.fontSizeXs
                wrap: true
            }
        }

        // 2. 长边限制（可选）
        RowLayout {
            Layout.fillWidth: true
            spacing: 6

            MText { text: "尺寸限制"; color: Theme.textSecondary; fontSize: Theme.fontSizeSm }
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
                    compact: true
                    active: cvtModal.maxEdge === Number(modelData.px)
                    text: String(modelData.label)
                    onClicked: cvtModal.maxEdge = Number(modelData.px)
                }
            }
        }

        Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

        // 3. HDR 转 SDR 色调映射控制
        ColumnLayout {
            Layout.fillWidth: true
            spacing: 8

            RowLayout {
                Layout.fillWidth: true
                spacing: 8

                MText {
                    text: "HDR 转 SDR 色调映射"
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeSm
                    fontWeight: Theme.weightEmphasis
                }

                MButton {
                    compact: true
                    variant: "ghost"
                    text: cvtModal.showHdrOptions ? "收起选项" : "展开算子/EV"
                    onClicked: cvtModal.showHdrOptions = !cvtModal.showHdrOptions
                }

                Item { Layout.fillWidth: true }

                MButton {
                    compact: true
                    active: cvtModal.hdrToSdr
                    text: cvtModal.hdrToSdr ? "自动开启" : "已关闭"
                    onClicked: cvtModal.hdrToSdr = !cvtModal.hdrToSdr
                }
            }

            ColumnLayout {
                visible: cvtModal.showHdrOptions && cvtModal.hdrToSdr
                Layout.fillWidth: true
                spacing: 6

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6

                    MText { text: "映射算子"; color: Theme.textSecondary; fontSize: Theme.fontSizeXs }
                    Item { Layout.fillWidth: true }

                    Repeater {
                        model: [
                            { id: "auto", label: "自动最优" },
                            { id: "agx", label: "AgX" },
                            { id: "bt2390", label: "BT.2390" },
                            { id: "aces", label: "ACES" },
                            { id: "reinhard", label: "Reinhard" }
                        ]
                        delegate: MButton {
                            required property var modelData
                            compact: true
                            active: cvtModal.toneMap === String(modelData.id)
                            text: String(modelData.label)
                            onClicked: cvtModal.toneMap = String(modelData.id)
                        }
                    }
                }

                GlassSliderRow {
                    Layout.fillWidth: true
                    label: "HDR 曝光补偿 (EV)"
                    valueText: (cvtModal.exposureEv > 0 ? "+" : "") + cvtModal.exposureEv.toFixed(2) + " EV"
                    minValue: -3.0
                    maxValue: 3.0
                    stepSize: 0.25
                    value: cvtModal.exposureEv
                    showSteppers: false
                    onValuePreviewed: (v) => cvtModal.exposureEv = Math.round(v * 4) / 4
                }
            }
        }

        Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderDivider }

        // 4. 保存方式选择（固定可见区，彻底避免被滚动裁剪）
        ColumnLayout {
            Layout.fillWidth: true
            spacing: 8

            RowLayout {
                Layout.fillWidth: true
                spacing: 8

                MText {
                    text: "保存方式"
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeSm
                    fontWeight: Theme.weightEmphasis
                }

                Item { Layout.fillWidth: true }

                MButton {
                    compact: true
                    active: cvtModal.saveMode === "same_dir"
                    text: "保存到原图目录"
                    onClicked: {
                        cvtModal.saveMode = "same_dir"
                        cvtModal.validationError = ""
                    }
                }

                MButton {
                    compact: true
                    active: cvtModal.saveMode === "save_as"
                    text: "另存为..."
                    onClicked: {
                        cvtModal.saveMode = "save_as"
                        cvtModal.validationError = ""
                        if (cvtModal.saveAsDir.trim().length === 0) {
                            cvtModal.openSaveAsPicker(false)
                        }
                    }
                }

                MButton {
                    compact: true
                    enabled: cvtModal.canWrite
                    active: cvtModal.saveMode === "overwrite"
                    variant: cvtModal.saveMode === "overwrite" ? "danger" : "default"
                    text: "覆盖原图"
                    onClicked: {
                        cvtModal.saveMode = "overwrite"
                        cvtModal.validationError = ""
                    }
                }
            }

            // 模式说明 / 另存为路径与文件名选择器
            MText {
                visible: cvtModal.saveMode === "same_dir"
                Layout.fillWidth: true
                text: "转换后的文件将保留原文件名保存在原图所在文件夹，若遇同名自动追加序号避免覆盖原图。"
                color: Theme.textMuted
                fontSize: Theme.fontSizeXs
                wrap: true
            }

            ColumnLayout {
                visible: cvtModal.saveMode === "save_as"
                Layout.fillWidth: true
                spacing: 6

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6

                    Rectangle {
                        Layout.fillWidth: true
                        implicitHeight: 30
                        radius: Theme.radiusSm
                        color: Theme.bgInputFocus
                        border.width: 1
                        border.color: cvtModal.saveAsDir.length > 0 ? Theme.accent : Theme.borderSubtle

                        MText {
                            anchors.fill: parent
                            anchors.leftMargin: 8
                            anchors.rightMargin: 8
                            verticalAlignment: Text.AlignVCenter
                            text: cvtModal.saveAsDir.length > 0
                                ? cvtModal.saveAsDir
                                : (cvtModal.isSingle ? "未选择保存目录（点右侧按钮或直接点下方转换选择）" : "未选择目标文件夹...")
                            color: cvtModal.saveAsDir.length > 0 ? Theme.textPrimary : Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            elideRight: true
                        }
                    }

                    MButton {
                        visible: cvtModal.isSingle
                        compact: true
                        text: "选文件..."
                        onClicked: cvtModal.openSaveAsPicker(false)
                    }

                    MButton {
                        compact: true
                        text: cvtModal.isSingle ? "选目录..." : "选择目录..."
                        onClicked: cvtModal.openSaveFolderOnly()
                    }
                }

                // 单图另存为支持直接在弹窗内自定义输出文件名（默认预填原文件名，留空亦自动保留原名）
                RowLayout {
                    visible: cvtModal.isSingle
                    Layout.fillWidth: true
                    spacing: 6

                    MText {
                        text: "文件名"
                        color: Theme.textSecondary
                        fontSize: Theme.fontSizeXs
                    }

                    Rectangle {
                        Layout.fillWidth: true
                        implicitHeight: 30
                        radius: Theme.radiusSm
                        color: Theme.bgInputFocus
                        border.width: 1
                        border.color: customNameInput.activeFocus ? Theme.accent : Theme.borderSubtle

                        TextInput {
                            id: customNameInput
                            anchors.fill: parent
                            anchors.leftMargin: 8
                            anchors.rightMargin: 8
                            verticalAlignment: TextInput.AlignVCenter
                            color: Theme.textPrimary
                            selectionColor: Theme.textSelectionBg
                            selectedTextColor: Theme.textSelectionFg
                            selectByMouse: true
                            clip: true
                            font.family: Theme.fontFamilyUI
                            font.pixelSize: Theme.fontSizeXs
                            font.hintingPreference: Font.PreferNoHinting
                            font.variableAxes: Theme.fontAxesRegular
                            text: cvtModal.customFileName
                            onTextEdited: cvtModal.customFileName = text
                        }

                        MText {
                            visible: customNameInput.text.length === 0
                            anchors.fill: parent
                            anchors.leftMargin: 8
                            anchors.rightMargin: 8
                            verticalAlignment: Text.AlignVCenter
                            text: cvtModal.originalStem.length > 0
                                ? ("留空则保留原名：" + cvtModal.originalStem)
                                : "留空则保留原文件名"
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            elideRight: true
                        }
                    }

                    MPill {
                        label: "." + cvtModal.targetFormat
                        active: false
                    }
                }

                MText {
                    visible: !cvtModal.isSingle
                    Layout.fillWidth: true
                    text: "批量另存为将自动为每张图片保留各自的原文件名，若遇同名自动追加序号。"
                    color: Theme.textMuted
                    fontSize: Theme.fontSizeXs
                    wrap: true
                }
            }

            Rectangle {
                visible: cvtModal.saveMode === "overwrite"
                Layout.fillWidth: true
                implicitHeight: owHint.implicitHeight + 12
                radius: Theme.radiusSm
                color: Theme.bgCanvas
                border.width: 1
                border.color: Theme.statusError

                MText {
                    id: owHint
                    anchors.fill: parent
                    anchors.margins: 6
                    text: "注意：覆盖原图将直接替换磁盘原文件并同步素材库记录，点击下方按钮将进入二次确认。"
                    color: Theme.statusError
                    fontSize: Theme.fontSizeXs
                    wrap: true
                }
            }
        }

        MText {
            visible: cvtModal.validationError.length > 0
            Layout.fillWidth: true
            text: cvtModal.validationError
            color: Theme.statusError
            fontSize: Theme.fontSizeXs
            wrap: true
        }

        // 底部按钮栏
        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            Item { Layout.fillWidth: true }

            MButton {
                text: "取消"
                variant: "ghost"
                onClicked: cvtModal.open = false
            }

            MButton {
                enabled: !AssetContextController.busy
                variant: cvtModal.saveMode === "overwrite" ? "danger" : "primary"
                text: cvtModal.saveMode === "overwrite"
                    ? "下一步（二次确认）"
                    : (cvtModal.saveMode === "save_as" && cvtModal.saveAsDir.length === 0
                        ? "选择路径并转换..."
                        : "开始转换")
                onClicked: cvtModal.handlePrimaryAction()
            }
        }
    }

    // ═══ 步骤 2：覆盖原图高危二次确认 ═══
    ColumnLayout {
        visible: cvtModal.confirmStep
        Layout.fillWidth: true
        spacing: 12

        Rectangle {
            Layout.fillWidth: true
            implicitHeight: confirmCol.implicitHeight + 20
            radius: Theme.radiusSm
            color: Theme.bgCanvas
            border.width: 1
            border.color: Theme.statusError

            ColumnLayout {
                id: confirmCol
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.margins: 10
                spacing: 8

                MText {
                    Layout.fillWidth: true
                    text: "确认永久覆盖磁盘上的原图文件？"
                    color: Theme.statusError
                    fontSize: Theme.fontSizeMd
                    fontWeight: Theme.weightEmphasis
                    wrap: true
                }

                MText {
                    Layout.fillWidth: true
                    text: "即将以 " + cvtModal.formatDisplayName(cvtModal.targetFormat)
                        + " 替换以下原始图像（若扩展名变化，旧后缀文件将被删除并同步更新素材库记录），该操作不可撤销。"
                    color: Theme.textPrimary
                    fontSize: Theme.fontSizeSm
                    wrap: true
                }

                Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

                MText {
                    Layout.fillWidth: true
                    text: "受影响素材（共 " + cvtModal.assetCount + " 张）："
                    color: Theme.textSecondary
                    fontSize: Theme.fontSizeXs
                    fontWeight: Theme.weightEmphasis
                }

                Repeater {
                    model: cvtModal.confirmStep ? cvtModal.affectedPreviewLines() : []
                    delegate: MText {
                        required property string modelData
                        Layout.fillWidth: true
                        text: modelData
                        color: Theme.textBody
                        fontSize: Theme.fontSizeXs
                        elideRight: true
                    }
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: 8

            Item { Layout.fillWidth: true }

            MButton {
                text: "返回修改"
                variant: "ghost"
                onClicked: cvtModal.confirmStep = false
            }

            MButton {
                enabled: !AssetContextController.busy
                text: "确认覆盖原图并转换"
                variant: "danger"
                onClicked: cvtModal.submitConversion(true)
            }
        }
    }
}
