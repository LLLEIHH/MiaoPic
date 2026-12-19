// PreferencesLocalAiSection.qml — 偏好设置：本地 AI 识图、离线模型（支持自定义源与自定义模型）与显存保护
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Dialogs
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: localSec
    spacing: 0

    readonly property var cfg: AiMcpController.localAiConfig || ({})
    readonly property var customCfg: (cfg && cfg.customModel) ? cfg.customModel : ({})
    readonly property var hw: AiMcpController.hardwareProfile || ({})
    readonly property var guard: AiMcpController.vramGuardDecision || ({})
    readonly property var worker: AiMcpController.localWorkerStatus || ({})
    readonly property var vecStats: AiMcpController.vectorStats || ({})
    readonly property var visualStats: (vecStats && vecStats.visual) ? vecStats.visual : ({})

    readonly property bool localEnabled: cfg.enabled !== false
    readonly property string activeTier: cfg.activeTier ? String(cfg.activeTier) : "auto"
    readonly property int idleSecs: Number(cfg.idleUnloadSecs || 30)
    readonly property int vramLimit: Number(cfg.vramLimitPercent || 75)
    readonly property bool yieldFg: cfg.yieldOnForegroundApps !== false
    readonly property bool fallbackCpu: cfg.fallbackToCpuOnYield !== false

    property string importTargetTier: "lite"
    property bool showAdvancedSource: false
    property bool showCustomEditor: false
    property int customImageSize: Number(customCfg.imageSize || 224)
    property string customNormMode: String(customCfg.normalizeMode || "siglip")

    function saveCustomModelFields(): void {
        AiMcpController.saveLocalAiConfig({
            customModel: {
                name: customNameInput.text.trim() || "自定义模型",
                visionSource: customVisionInput.text.trim(),
                textSource: customTextInput.text.trim(),
                tokenizerSource: customTokInput.text.trim(),
                ocrDetSource: customOcrDetInput.text.trim(),
                ocrRecSource: customOcrRecInput.text.trim(),
                ocrDictSource: customOcrDictInput.text.trim(),
                imageSize: localSec.customImageSize,
                normalizeMode: localSec.customNormMode
            }
        })
    }

    function syncInputsFromConfig(): void {
        const c = localSec.cfg || ({})
        const cm = (c && c.customModel) ? c.customModel : ({})
        mirrorInput.text = String(c.mirrorBaseUrl || "https://modelscope.cn/models")
        runtimeUrlInput.text = String(c.runtimeDownloadUrl || "")
        modelsDirInput.text = String(c.modelsDir || "")
        customNameInput.text = String(cm.name || "自定义模型")
        customVisionInput.text = String(cm.visionSource || "")
        customTextInput.text = String(cm.textSource || "")
        customTokInput.text = String(cm.tokenizerSource || "")
        customOcrDetInput.text = String(cm.ocrDetSource || "")
        customOcrRecInput.text = String(cm.ocrRecSource || "")
        customOcrDictInput.text = String(cm.ocrDictSource || "")
        localSec.customImageSize = Number(cm.imageSize || 224)
        localSec.customNormMode = String(cm.normalizeMode || "siglip")
        if (localSec.activeTier === "custom") {
            localSec.showCustomEditor = true
        }
    }

    Component.onCompleted: {
        AiMcpController.refreshLocalAiStatus()
        syncInputsFromConfig()
    }

    Connections {
        target: AiMcpController
        function onLocalAiStateChanged(): void {
            if (!mirrorInput.inputFocused && !runtimeUrlInput.inputFocused && !modelsDirInput.inputFocused
                && !customNameInput.inputFocused && !customVisionInput.inputFocused
                && !customTextInput.inputFocused && !customTokInput.inputFocused
                && !customOcrDetInput.inputFocused && !customOcrRecInput.inputFocused
                && !customOcrDictInput.inputFocused) {
                localSec.syncInputsFromConfig()
            }
        }
    }

    FolderDialog {
        id: importModelDirDialog
        title: "选择包含本地模型文件的文件夹"
        onAccepted: AiMcpController.importLocalModelDir(localSec.importTargetTier, selectedFolder.toString())
    }

    FolderDialog {
        id: modelsRootDialog
        title: "选择离线模型保存目录"
        onAccepted: {
            const p = LibraryController.urlToLocalPath(selectedFolder)
            if (p.length === 0) return
            modelsDirInput.text = p
            AiMcpController.saveLocalAiConfig({ modelsDir: p })
        }
    }

    // 分组：本地离线 AI
    MText {
        Layout.leftMargin: 4
        Layout.topMargin: 4
        Layout.bottomMargin: 2
        text: "本地离线 AI"
        color: Theme.textMuted
        fontSize: Theme.fontSizeXs
        fontWeight: Theme.weightEmphasis
    }

    // 1. 本地识图开关与显卡状态
    MSettingsRow {
        title: "本地 AI 识图"
        description: "完全离线运行，空闲自动释放显存，不卡 PS / Blender"

        RowLayout {
            spacing: 8
            MButton {
                text: "释放显存"
                variant: "ghost"
                compact: true
                enabled: Boolean(localSec.worker.running)
                onClicked: AiMcpController.stopLocalWorker()
            }
            MButton {
                text: "刷新"
                variant: "ghost"
                compact: true
                onClicked: AiMcpController.refreshLocalAiStatus()
            }
            MToggleSwitch {
                checked: localSec.localEnabled
                onToggled: (next) => AiMcpController.saveLocalAiConfig({ enabled: next })
            }
        }

        footer: [
            Rectangle {
                Layout.fillWidth: true
                implicitHeight: hwCol.implicitHeight + 28
                radius: Theme.radiusSm
                color: Theme.bgSurfaceSubtle
                border.width: 0

                ColumnLayout {
                    id: hwCol
                    anchors { left: parent.left; right: parent.right; top: parent.top; margins: 14 }
                    spacing: 9

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 8
                        MText {
                            Layout.fillWidth: true
                            text: String(localSec.hw.gpuName || "正在检测显卡...")
                                + (Number(localSec.hw.dedicatedVramMb || 0) > 0
                                    ? (" · " + (Number(localSec.hw.dedicatedVramMb) / 1024.0).toFixed(1) + " GB 显存")
                                    : "")
                                + (Number(localSec.hw.systemRamMb || 0) > 0
                                    ? (" · " + (Number(localSec.hw.systemRamMb) / 1024.0).toFixed(0) + " GB 内存")
                                    : "")
                            color: Theme.textEmphasis
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightEmphasis
                            elideRight: true
                        }
                        MPill {
                            label: localSec.worker.running
                                ? ("运行中 · " + Number(localSec.worker.idleRemainingSecs || 0) + " 秒后释放")
                                : "空闲 · 不占显存"
                            active: Boolean(localSec.worker.running)
                        }
                    }

                    // 显存占用进度条
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 8
                        visible: Number(localSec.hw.dedicatedVramMb || 0) > 0

                        MText {
                            text: "显存占用 " + Math.round(Number(localSec.hw.vramUsagePercent || 0)) + "%"
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                        }
                        Rectangle {
                            Layout.fillWidth: true
                            implicitHeight: 6
                            radius: 3
                            color: Theme.isDark ? "#24FFFFFF" : "#1F0F172A"
                            Rectangle {
                                height: parent.height
                                radius: 3
                                width: Math.max(4, parent.width * Math.min(1.0, Number(localSec.hw.vramUsagePercent || 0) / 100.0))
                                color: Number(localSec.hw.vramUsagePercent || 0) >= localSec.vramLimit
                                    ? Theme.statusBusy : Theme.accent
                            }
                        }
                        MText {
                            text: "上限 " + localSec.vramLimit + "%"
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                        }
                    }

                    MText {
                        Layout.fillWidth: true
                        visible: String(localSec.hw.recommendationReason || "").length > 0
                        text: String(localSec.hw.recommendationReason || "")
                        color: Theme.accent
                        fontSize: Theme.fontSizeXs
                        wrap: true
                    }

                    MText {
                        Layout.fillWidth: true
                        visible: String(localSec.guard.reason || "").length > 0
                        text: String(localSec.guard.reason || "")
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                        wrap: true
                    }
                }
            }
        ]
    }

    // 2. 离线模型与下载源（内置两档 + 自定义模型 + 自定义下载源）
    MSettingsRow {
        title: "离线模型"
        description: "按需下载，支持离线搜图和识字；也可自定义模型与下载源"

        MOptionChipsRow {
            model: [
                { id: "auto", label: "自动推荐" },
                { id: "lite", label: "轻量版" },
                { id: "pro", label: "高精度版" },
                { id: "custom", label: "自定义" }
            ]
            currentValue: localSec.activeTier
            onSelected: (v) => {
                const t = String(v)
                if (t === "custom") localSec.showCustomEditor = true
                AiMcpController.setLocalModelTier(t)
            }
        }

        footer: [
            ColumnLayout {
                Layout.fillWidth: true
                spacing: 10

                // 模型包卡片（轻量版 / 高精度版 / 自定义）
                Repeater {
                    model: AiMcpController.modelPacks
                    delegate: Rectangle {
                        id: packCard
                        required property var modelData
                        readonly property string tierId: String(modelData.tier || "lite")
                        readonly property bool isCustom: tierId === "custom"
                        readonly property string stateStr: String(modelData.installState || "not_installed")
                        readonly property bool isReady: stateStr === "ready"
                        readonly property bool ortReady: Boolean(modelData.onnxRuntimeReady)

                        Layout.fillWidth: true
                        implicitHeight: packCol.implicitHeight + 28
                        radius: Theme.radiusSm
                        color: Boolean(modelData.active)
                            ? Theme.accentSoft
                            : Theme.bgSurfaceSubtle
                        border.width: Boolean(modelData.active) ? 1 : 0
                        border.color: Theme.accentRing

                        ColumnLayout {
                            id: packCol
                            anchors { left: parent.left; right: parent.right; top: parent.top; margins: 14 }
                            spacing: 8

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6

                                MText {
                                    text: String(packCard.modelData.title || "")
                                    color: Theme.textEmphasis
                                    fontSize: Theme.fontSizeMd
                                    fontWeight: Theme.weightEmphasis
                                }
                                MPill {
                                    visible: Boolean(packCard.modelData.recommended)
                                    label: "推荐"
                                    active: true
                                }
                                MPill {
                                    visible: Boolean(packCard.modelData.active)
                                    label: "使用中"
                                    active: false
                                }
                                Item { Layout.fillWidth: true }
                                MText {
                                    text: packCard.isReady
                                        ? (packCard.ortReady ? "已就绪" : "已下载（待装引擎）")
                                        : (packCard.stateStr === "partial" ? "下载不完整" : (packCard.isCustom ? "未配置" : "未下载"))
                                    color: (packCard.isReady && packCard.ortReady) ? Theme.statusOk : Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                }
                            }

                            MText {
                                Layout.fillWidth: true
                                text: String(packCard.modelData.subtitle || "")
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                                wrap: true
                            }

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
                                MText {
                                    Layout.fillWidth: true
                                    text: packCard.isCustom
                                        ? ("已装 " + (Number(packCard.modelData.installedBytes || 0) / (1024 * 1024)).toFixed(0) + " MB")
                                        : ("约 " + Number(packCard.modelData.estimatedDownloadMb || 0) + " MB · 需显存约 "
                                            + (Number(packCard.modelData.peakVramMb || 0) / 1024.0).toFixed(1) + " GB")
                                    color: Theme.textSecondary
                                    fontSize: Theme.fontSizeXs
                                    wrap: true
                                }

                                MButton {
                                    visible: packCard.isCustom
                                    text: localSec.showCustomEditor ? "收起设置" : "配置模型"
                                    variant: "ghost"
                                    compact: true
                                    onClicked: localSec.showCustomEditor = !localSec.showCustomEditor
                                }
                                MButton {
                                    text: "导入目录"
                                    variant: "ghost"
                                    compact: true
                                    enabled: !AiMcpController.aiTaskRunning
                                    onClicked: {
                                        localSec.importTargetTier = packCard.tierId
                                        importModelDirDialog.open()
                                    }
                                }
                                MButton {
                                    text: packCard.isReady
                                        ? (packCard.ortReady ? "检查更新" : "补全引擎")
                                        : (packCard.isCustom ? "下载/加载" : "下载")
                                    variant: (packCard.isReady && packCard.ortReady) ? "default" : "primary"
                                    compact: true
                                    enabled: !AiMcpController.aiTaskRunning
                                    onClicked: {
                                        if (packCard.isCustom) localSec.saveCustomModelFields()
                                        AiMcpController.downloadModelPack(packCard.tierId)
                                    }
                                }
                                MButton {
                                    visible: packCard.stateStr !== "not_installed"
                                    text: "删除"
                                    variant: "danger"
                                    compact: true
                                    enabled: !AiMcpController.aiTaskRunning
                                    onClicked: AiMcpController.uninstallModelPack(packCard.tierId)
                                }
                            }
                        }
                    }
                }

                // 自定义模型配置面板（点击「自定义」或「配置模型」展开）
                Rectangle {
                    visible: localSec.showCustomEditor
                    Layout.fillWidth: true
                    implicitHeight: customCol.implicitHeight + 28
                    radius: Theme.radiusSm
                    color: Theme.bgSurfaceSubtle
                    border.width: 0

                    ColumnLayout {
                        id: customCol
                        anchors { left: parent.left; right: parent.right; top: parent.top; margins: 14 }
                        spacing: 10

                        MText {
                            Layout.fillWidth: true
                            text: "自定义模型（可填下载链接、仓库路径「组织/仓库:文件路径」或本机文件路径）"
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                            wrap: true
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6
                            MText { text: "名称"; Layout.preferredWidth: 68; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                            MTextField { id: customNameInput; Layout.fillWidth: true; placeholder: "如：我的 SigLIP2 模型" }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6
                            MText { text: "搜图模型"; Layout.preferredWidth: 68; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                            MTextField { id: customVisionInput; Layout.fillWidth: true; placeholder: "vision.onnx 下载链接 / 仓库路径 / 本机路径" }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6
                            MText { text: "文本模型"; Layout.preferredWidth: 68; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                            MTextField { id: customTextInput; Layout.fillWidth: true; placeholder: "可选：text.onnx（用于离线以文搜图）" }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6
                            MText { text: "分词文件"; Layout.preferredWidth: 68; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                            MTextField { id: customTokInput; Layout.fillWidth: true; placeholder: "可选：tokenizer.model 或 tokenizer.json" }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6
                            MText { text: "识字检测"; Layout.preferredWidth: 68; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                            MTextField { id: customOcrDetInput; Layout.fillWidth: true; placeholder: "可选：ocr_det.onnx 链接或本机路径" }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6
                            MText { text: "识字识别"; Layout.preferredWidth: 68; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                            MTextField { id: customOcrRecInput; Layout.fillWidth: true; placeholder: "可选：ocr_rec.onnx 链接或本机路径" }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6
                            MText { text: "识字字典"; Layout.preferredWidth: 68; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                            MTextField { id: customOcrDictInput; Layout.fillWidth: true; placeholder: "可选：inference.yml 或 dict.txt" }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 8
                            MText { text: "输入尺寸"; Layout.preferredWidth: 68; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                            MOptionChipsRow {
                                model: [
                                    { id: 224, label: "224" },
                                    { id: 256, label: "256" },
                                    { id: 384, label: "384" },
                                    { id: 512, label: "512" }
                                ]
                                currentValue: localSec.customImageSize
                                onSelected: (v) => { localSec.customImageSize = Number(v) }
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 8
                            MText { text: "色彩标准"; Layout.preferredWidth: 68; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                            MOptionChipsRow {
                                model: [
                                    { id: "siglip", label: "SigLIP" },
                                    { id: "clip", label: "CLIP" }
                                ]
                                currentValue: localSec.customNormMode
                                onSelected: (v) => { localSec.customNormMode = String(v) }
                            }
                            Item { Layout.fillWidth: true }
                            MButton {
                                text: "保存"
                                compact: true
                                onClicked: localSec.saveCustomModelFields()
                            }
                            MButton {
                                text: "保存并下载"
                                variant: "primary"
                                compact: true
                                enabled: !AiMcpController.aiTaskRunning
                                onClicked: {
                                    localSec.saveCustomModelFields()
                                    AiMcpController.setLocalModelTier("custom")
                                    AiMcpController.downloadModelPack("custom")
                                }
                            }
                        }
                    }
                }

                // 自定义下载源区域
                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: srcCol.implicitHeight + 28
                    radius: Theme.radiusSm
                    color: Theme.bgSurfaceSubtle
                    border.width: 0

                    ColumnLayout {
                        id: srcCol
                        anchors { left: parent.left; right: parent.right; top: parent.top; margins: 14 }
                        spacing: 10

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 8
                            MText {
                                text: "下载源"
                                color: Theme.textMuted
                                fontSize: Theme.fontSizeXs
                            }
                            MOptionChipsRow {
                                model: [
                                    { id: "https://modelscope.cn/models", label: "魔搭（国内推荐）" },
                                    { id: "https://hf-mirror.com", label: "HF 镜像" },
                                    { id: "https://huggingface.co", label: "官方源" }
                                ]
                                currentValue: {
                                    if (mirrorInput.text.indexOf("modelscope.cn") >= 0) return "https://modelscope.cn/models"
                                    if (mirrorInput.text.indexOf("hf-mirror.com") >= 0) return "https://hf-mirror.com"
                                    if (mirrorInput.text.indexOf("huggingface.co") >= 0) return "https://huggingface.co"
                                    return ""
                                }
                                onSelected: (v) => {
                                    const url = String(v)
                                    mirrorInput.text = url
                                    AiMcpController.saveLocalAiConfig({ mirrorBaseUrl: url })
                                }
                            }
                            Item { Layout.fillWidth: true }
                            MButton {
                                text: localSec.showAdvancedSource ? "收起高级" : "高级"
                                compact: true
                                variant: "ghost"
                                onClicked: localSec.showAdvancedSource = !localSec.showAdvancedSource
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6
                            MTextField {
                                id: mirrorInput
                                Layout.fillWidth: true
                                placeholder: "自定义下载源地址，支持 {repo} 和 {path} 模板"
                            }
                            MButton {
                                text: "保存"
                                compact: true
                                onClicked: AiMcpController.saveLocalAiConfig({ mirrorBaseUrl: mirrorInput.text.trim() })
                            }
                        }

                        // 高级项：推理引擎下载地址 & 本地存放目录
                        ColumnLayout {
                            visible: localSec.showAdvancedSource
                            Layout.fillWidth: true
                            spacing: 6

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
                                MText {
                                    text: "引擎源"
                                    Layout.preferredWidth: 52
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                }
                                MTextField {
                                    id: runtimeUrlInput
                                    Layout.fillWidth: true
                                    placeholder: "留空使用微软官方 DirectML 运行时（支持 .nupkg/.zip/.dll）"
                                }
                                MButton {
                                    text: "保存"
                                    compact: true
                                    onClicked: AiMcpController.saveLocalAiConfig({ runtimeDownloadUrl: runtimeUrlInput.text.trim() })
                                }
                            }

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6
                                MText {
                                    text: "存放目录"
                                    Layout.preferredWidth: 52
                                    color: Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                }
                                MTextField {
                                    id: modelsDirInput
                                    Layout.fillWidth: true
                                    placeholder: "留空默认存放在系统本地数据目录"
                                }
                                MButton {
                                    text: "选择"
                                    compact: true
                                    onClicked: modelsRootDialog.open()
                                }
                                MButton {
                                    text: "保存"
                                    compact: true
                                    onClicked: AiMcpController.saveLocalAiConfig({ modelsDir: modelsDirInput.text.trim() })
                                }
                            }
                        }
                    }
                }
            }
        ]
    }

    // 3. 显存保护
    MSettingsRow {
        title: "显存保护"
        description: "空闲自动释放显存，避免和修图、建模软件抢资源"

        footer: [
            ColumnLayout {
                Layout.fillWidth: true
                spacing: 12

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8
                    MText {
                        text: "空闲自动释放"
                        Layout.preferredWidth: 96
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                    }
                    MOptionChipsRow {
                        model: [
                            { id: 15, label: "15 秒" },
                            { id: 30, label: "30 秒（推荐）" },
                            { id: 60, label: "1 分钟" },
                            { id: 120, label: "2 分钟" }
                        ]
                        currentValue: localSec.idleSecs
                        onSelected: (v) => AiMcpController.saveLocalAiConfig({ idleUnloadSecs: Number(v) })
                    }
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8
                    MText {
                        text: "显存占用上限"
                        Layout.preferredWidth: 96
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                    }
                    MOptionChipsRow {
                        model: [
                            { id: 60, label: "60%" },
                            { id: 75, label: "75%（推荐）" },
                            { id: 85, label: "85%" }
                        ]
                        currentValue: localSec.vramLimit
                        onSelected: (v) => AiMcpController.saveLocalAiConfig({ vramLimitPercent: Number(v) })
                    }
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8
                    MText {
                        Layout.fillWidth: true
                        text: "使用 PS / Blender 等软件时自动让出显卡"
                        color: Theme.textBody
                        fontSize: Theme.fontSizeXs
                    }
                    MToggleSwitch {
                        compact: true
                        checked: localSec.yieldFg
                        onToggled: (next) => AiMcpController.saveLocalAiConfig({ yieldOnForegroundApps: next })
                    }
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8
                    MText {
                        Layout.fillWidth: true
                        text: "让出显卡时改用 CPU 继续"
                        color: Theme.textBody
                        fontSize: Theme.fontSizeXs
                    }
                    MToggleSwitch {
                        compact: true
                        checked: localSec.fallbackCpu
                        onToggled: (next) => AiMcpController.saveLocalAiConfig({ fallbackToCpuOnYield: next })
                    }
                }
            }
        ]
    }

    // 4. 离线搜图与识字
    MSettingsRow {
        showDivider: false
        title: "离线搜图与识字"
        description: "已索引 " + Number(localSec.visualStats.indexedAssets || 0)
            + " / " + Number(localSec.vecStats.totalAssets || 0)
            + " 张图片，支持局部框选找相似图和识别图中文字"

        RowLayout {
            spacing: 6
            MButton {
                text: AiMcpController.aiTaskRunning ? "处理中..." : "建立搜图索引"
                variant: "primary"
                compact: true
                enabled: LibraryController.libraryOpen && !LibraryController.readOnly && !AiMcpController.aiTaskRunning
                onClicked: AiMcpController.buildVisualIndex([])
            }
            MButton {
                text: "识别图中文字"
                compact: true
                enabled: LibraryController.libraryOpen && !LibraryController.readOnly && !AiMcpController.aiTaskRunning
                onClicked: AiMcpController.runLocalOcr([])
            }
            MButton {
                visible: AiMcpController.aiTaskRunning
                text: "取消"
                variant: "danger"
                compact: true
                onClicked: AiMcpController.cancelAiTask()
            }
        }

        footer: [
            ColumnLayout {
                Layout.fillWidth: true
                visible: AiMcpController.aiTaskRunning
                spacing: 4
                MText {
                    Layout.fillWidth: true
                    text: AiMcpController.aiTaskLabel
                        + (AiMcpController.aiTaskTotal > 0
                            ? (" (" + AiMcpController.aiTaskDone + " / " + AiMcpController.aiTaskTotal + ")")
                            : "")
                        + (AiMcpController.aiTaskCurrentItem.length > 0 ? (" · " + AiMcpController.aiTaskCurrentItem) : "")
                    color: Theme.accent
                    fontSize: Theme.fontSizeXs
                    elideRight: true
                }
            }
        ]
    }
}
