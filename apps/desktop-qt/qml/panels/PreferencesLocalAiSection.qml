// PreferencesLocalAiSection.qml — 偏好设置：本地离线 AI（硬件自适应档位 / 按需模型包 / 显存保护 / 离线搜图与识字）
pragma ComponentBehavior: Bound

import QtQuick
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
    property bool showDownloadSource: false
    property bool showAdvancedSource: false
    property bool showCustomEditor: false
    property bool showVramPolicy: false
    property int customImageSize: Number(customCfg.imageSize || 224)
    property string customNormMode: String(customCfg.normalizeMode || "siglip")

    function mirrorDisplayName(urlText: string): string {
        const u = String(urlText || "").trim()
        if (u.length === 0 || u.indexOf("modelscope.cn") >= 0) return "魔搭 ModelScope（国内推荐）"
        if (u.indexOf("hf-mirror.com") >= 0) return "HF 镜像（hf-mirror.com）"
        if (u.indexOf("huggingface.co") >= 0) return "Hugging Face 官方源"
        return u
    }

    function idleLabel(secs: int): string {
        if (secs >= 60 && secs % 60 === 0) return (secs / 60) + " 分钟"
        return secs + " 秒"
    }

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

    // 顶部功能定位说明条
    Rectangle {
        Layout.fillWidth: true
        Layout.bottomMargin: 6
        implicitHeight: localGuideLbl.implicitHeight + 20
        radius: Theme.radiusSm
        color: Theme.bgSurfaceSubtle

        MText {
            id: localGuideLbl
            anchors { left: parent.left; right: parent.right; verticalCenter: parent.verticalCenter; leftMargin: 12; rightMargin: 12 }
            text: "完全在本机离线运行，无需 API Key 也不上传图片；用于以图搜图、框选局部找相似图、离线以文搜图以及识别图中文字（OCR）。"
            color: Theme.textSecondary
            fontSize: Theme.fontSizeXs
            wrap: true
        }
    }

    // 1. 总开关与本机显卡状态
    MSettingsRow {
        showDivider: localSec.localEnabled
        title: "启用本地离线 AI"
        description: localSec.localEnabled
            ? "按需启动独立推理进程，空闲后自动卸载释放显存"
            : "已停用 · 开启后可使用离线以图搜图、局部框选找相似和图片识字"

        RowLayout {
            spacing: 8
            MPill {
                label: !localSec.localEnabled
                    ? "已停用"
                    : (localSec.worker.running
                        ? ("运行中 · " + Number(localSec.worker.idleRemainingSecs || 0) + " 秒后释放")
                        : "待机 · 不占显存")
                dotColor: !localSec.localEnabled
                    ? Theme.textMuted
                    : (localSec.worker.running ? Theme.accent : Theme.statusOk)
                active: localSec.localEnabled && Boolean(localSec.worker.running)
            }
            MToggleSwitch {
                checked: localSec.localEnabled
                onToggled: (next) => AiMcpController.saveLocalAiConfig({ enabled: next })
            }
        }

        footer: [
            Rectangle {
                visible: localSec.localEnabled
                Layout.fillWidth: true
                implicitHeight: hwCol.implicitHeight + 24
                radius: Theme.radiusCard
                color: Theme.bgSurfaceSubtle
                border.width: 1
                border.color: Theme.borderSubtle

                ColumnLayout {
                    id: hwCol
                    anchors { left: parent.left; right: parent.right; top: parent.top; margins: 12 }
                    spacing: 8

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 6

                        MText {
                            Layout.fillWidth: true
                            text: String(localSec.hw.gpuName || "正在检测硬件...")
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
                        MButton {
                            visible: Boolean(localSec.worker.running)
                            text: "释放显存"
                            variant: "ghost"
                            compact: true
                            onClicked: AiMcpController.stopLocalWorker()
                        }
                        MButton {
                            text: "刷新"
                            variant: "ghost"
                            compact: true
                            onClicked: AiMcpController.refreshLocalAiStatus()
                        }
                    }

                    // 显存占用进度条
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 8
                        visible: Number(localSec.hw.dedicatedVramMb || 0) > 0

                        MText {
                            text: "显存 " + Math.round(Number(localSec.hw.vramUsagePercent || 0)) + "%"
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
                            text: "保护上限 " + localSec.vramLimit + "%"
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                        }
                    }

                    MText {
                        Layout.fillWidth: true
                        visible: String(localSec.hw.recommendationReason || "").length > 0
                            || String(localSec.guard.reason || "").length > 0
                        text: {
                            const rec = String(localSec.hw.recommendationReason || "").trim()
                            const grd = String(localSec.guard.reason || "").trim()
                            if (rec.length > 0 && grd.length > 0) return rec + " · " + grd
                            return rec.length > 0 ? rec : grd
                        }
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                        wrap: true
                    }
                }
            }
        ]
    }

    // 2. 离线模型包选择与下载源
    MSettingsRow {
        visible: localSec.localEnabled
        title: "离线模型包"
        description: "轻量版适合核显与普通电脑；高精度版中文搜图与复杂识字更准（建议 8GB+ 独显）"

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
                spacing: 8

                // 模型包卡片（默认仅展示轻量版/高精度版；选中「自定义」或已装自定义包时再显示自定义卡片）
                Repeater {
                    model: AiMcpController.modelPacks
                    delegate: Rectangle {
                        id: packCard
                        required property var modelData
                        readonly property string tierId: String(packCard.modelData.tier || "lite")
                        readonly property bool isCustom: packCard.tierId === "custom"
                        readonly property string stateStr: String(packCard.modelData.installState || "not_installed")
                        readonly property bool isReady: packCard.stateStr === "ready"
                        readonly property bool ortReady: Boolean(packCard.modelData.onnxRuntimeReady)
                        readonly property bool showCard: !packCard.isCustom
                            || localSec.activeTier === "custom"
                            || localSec.showCustomEditor
                            || packCard.stateStr !== "not_installed"

                        visible: packCard.showCard
                        Layout.fillWidth: true
                        implicitHeight: packCard.showCard ? (packCol.implicitHeight + 24) : 0
                        radius: Theme.radiusCard
                        color: Boolean(packCard.modelData.active)
                            ? Theme.accentSoft
                            : Theme.bgSurfaceSubtle
                        border.width: 1
                        border.color: Boolean(packCard.modelData.active) ? Theme.accentRing : Theme.borderSubtle

                        ColumnLayout {
                            id: packCol
                            anchors { left: parent.left; right: parent.right; top: parent.top; margins: 12 }
                            spacing: 6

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
                                    label: "硬件推荐"
                                    active: true
                                }
                                MPill {
                                    visible: Boolean(packCard.modelData.active)
                                    label: "当前档位"
                                    active: false
                                }
                                Item { Layout.fillWidth: true }
                                MText {
                                    text: packCard.isReady
                                        ? (packCard.ortReady ? "已就绪" : "待补全推理引擎")
                                        : (packCard.stateStr === "partial" ? "下载不完整" : (packCard.isCustom ? "未配置" : "未下载"))
                                    color: (packCard.isReady && packCard.ortReady) ? Theme.statusOk : Theme.textMuted
                                    fontSize: Theme.fontSizeXs
                                    fontWeight: (packCard.isReady && packCard.ortReady) ? Theme.weightEmphasis : Theme.weightRegular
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
                                Layout.topMargin: 2
                                spacing: 6

                                MText {
                                    Layout.fillWidth: true
                                    text: packCard.isCustom
                                        ? ("已安装 " + (Number(packCard.modelData.installedBytes || 0) / (1024 * 1024)).toFixed(0) + " MB")
                                        : ("约 " + Number(packCard.modelData.estimatedDownloadMb || 0) + " MB · 峰值显存约 "
                                            + (Number(packCard.modelData.peakVramMb || 0) / 1024.0).toFixed(1) + " GB")
                                    color: Theme.textSecondary
                                    fontSize: Theme.fontSizeXs
                                    wrap: true
                                }

                                MButton {
                                    visible: packCard.isCustom
                                    text: localSec.showCustomEditor ? "收起参数" : "配置模型"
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

                // 自定义 ONNX 模型编辑器（按需展开）
                Rectangle {
                    visible: localSec.showCustomEditor
                    Layout.fillWidth: true
                    implicitHeight: customCol.implicitHeight + 24
                    radius: Theme.radiusCard
                    color: Theme.bgSurfaceSubtle
                    border.width: 1
                    border.color: Theme.borderSubtle

                    ColumnLayout {
                        id: customCol
                        anchors { left: parent.left; right: parent.right; top: parent.top; margins: 12 }
                        spacing: 8

                        MText {
                            Layout.fillWidth: true
                            text: "自定义 ONNX 模型参数（支持直链 URL、仓库路径「组织/仓库:文件路径」或本机路径）"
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
                            MText { text: "视觉模型"; Layout.preferredWidth: 68; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                            MTextField { id: customVisionInput; Layout.fillWidth: true; monospace: true; placeholder: "vision.onnx 下载链接 / 仓库路径 / 本机路径" }
                        }
                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6
                            MText { text: "文本模型"; Layout.preferredWidth: 68; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                            MTextField { id: customTextInput; Layout.fillWidth: true; monospace: true; placeholder: "可选：text.onnx（用于离线以文搜图）" }
                        }
                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6
                            MText { text: "分词文件"; Layout.preferredWidth: 68; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                            MTextField { id: customTokInput; Layout.fillWidth: true; monospace: true; placeholder: "可选：tokenizer.model 或 tokenizer.json" }
                        }
                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6
                            MText { text: "OCR 检测"; Layout.preferredWidth: 68; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                            MTextField { id: customOcrDetInput; Layout.fillWidth: true; monospace: true; placeholder: "可选：ocr_det.onnx 链接或本机路径" }
                        }
                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6
                            MText { text: "OCR 识别"; Layout.preferredWidth: 68; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                            MTextField { id: customOcrRecInput; Layout.fillWidth: true; monospace: true; placeholder: "可选：ocr_rec.onnx 链接或本机路径" }
                        }
                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 6
                            MText { text: "OCR 字典"; Layout.preferredWidth: 68; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                            MTextField { id: customOcrDictInput; Layout.fillWidth: true; monospace: true; placeholder: "可选：inference.yml 或 dict.txt" }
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

                // 下载源与存储路径（默认折叠为单行摘要，避免常驻干扰）
                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: srcWrapCol.implicitHeight + 20
                    radius: Theme.radiusSm
                    color: Theme.bgSurfaceSubtle

                    ColumnLayout {
                        id: srcWrapCol
                        anchors { left: parent.left; right: parent.right; top: parent.top; margins: 10 }
                        spacing: 8

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 8
                            MText {
                                Layout.fillWidth: true
                                text: "下载源：" + localSec.mirrorDisplayName(mirrorInput.text)
                                    + (modelsDirInput.text.trim().length > 0 ? " · 已自定义保存目录" : "")
                                color: Theme.textSecondary
                                fontSize: Theme.fontSizeXs
                                elideRight: true
                            }
                            MButton {
                                text: localSec.showDownloadSource ? "收起" : "修改源与目录"
                                variant: "ghost"
                                compact: true
                                onClicked: localSec.showDownloadSource = !localSec.showDownloadSource
                            }
                        }

                        ColumnLayout {
                            visible: localSec.showDownloadSource
                            Layout.fillWidth: true
                            spacing: 8

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 8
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
                                    text: localSec.showAdvancedSource ? "收起高级" : "引擎与目录"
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
                                    monospace: true
                                    placeholder: "自定义下载源地址，支持 {repo} 和 {path} 模板"
                                }
                                MButton {
                                    text: "保存"
                                    compact: true
                                    onClicked: AiMcpController.saveLocalAiConfig({ mirrorBaseUrl: mirrorInput.text.trim() })
                                }
                            }

                            ColumnLayout {
                                visible: localSec.showAdvancedSource
                                Layout.fillWidth: true
                                spacing: 6

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: 6
                                    MText {
                                        text: "引擎源"
                                        Layout.preferredWidth: 54
                                        color: Theme.textMuted
                                        fontSize: Theme.fontSizeXs
                                    }
                                    MTextField {
                                        id: runtimeUrlInput
                                        Layout.fillWidth: true
                                        monospace: true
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
                                        text: "保存目录"
                                        Layout.preferredWidth: 54
                                        color: Theme.textMuted
                                        fontSize: Theme.fontSizeXs
                                    }
                                    MTextField {
                                        id: modelsDirInput
                                        Layout.fillWidth: true
                                        monospace: true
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
            }
        ]
    }

    // 3. 离线搜图与识字索引
    MSettingsRow {
        visible: localSec.localEnabled
        title: "离线搜图与识字索引"
        description: "已建立视觉索引 " + Number(localSec.visualStats.indexedAssets || 0)
            + " / " + Number(localSec.vecStats.totalAssets || 0)
            + " 张 · 支持以图搜图、框选局部找相似和全文检索图中文字"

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
                spacing: 5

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

                Rectangle {
                    visible: AiMcpController.aiTaskTotal > 0
                    Layout.fillWidth: true
                    implicitHeight: 4
                    radius: 2
                    color: Theme.isDark ? "#24FFFFFF" : "#1F0F172A"
                    Rectangle {
                        anchors { left: parent.left; top: parent.top; bottom: parent.bottom }
                        radius: 2
                        width: parent.width * Math.min(1.0, AiMcpController.aiTaskDone / Math.max(1, AiMcpController.aiTaskTotal))
                        color: Theme.accent
                        Behavior on width { NumberAnimation { duration: 180; easing.type: Easing.OutCubic } }
                    }
                }
            }
        ]
    }

    // 4. 显存保护（默认展示一行实时策略摘要，点击展开细调）
    MSettingsRow {
        visible: localSec.localEnabled
        showDivider: false
        title: "显存保护与让步策略"
        description: "空闲 " + localSec.idleLabel(localSec.idleSecs) + "释放 · 显存上限 " + localSec.vramLimit + "%"
            + (localSec.yieldFg ? " · 使用 PS / Blender 时自动让出显卡" : " · 前台创作软件不让出")

        MButton {
            text: localSec.showVramPolicy ? "收起" : "调整策略"
            variant: "ghost"
            compact: true
            onClicked: localSec.showVramPolicy = !localSec.showVramPolicy
        }

        footer: [
            Rectangle {
                visible: localSec.showVramPolicy
                Layout.fillWidth: true
                implicitHeight: vramCol.implicitHeight + 24
                radius: Theme.radiusCard
                color: Theme.bgSurfaceSubtle
                border.width: 1
                border.color: Theme.borderSubtle

                ColumnLayout {
                    id: vramCol
                    anchors { left: parent.left; right: parent.right; top: parent.top; margins: 12 }
                    spacing: 10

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

                    Rectangle { Layout.fillWidth: true; implicitHeight: 1; color: Theme.borderSubtle }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 8
                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 1
                            MText { text: "使用 PS / Blender 等软件时自动让出显卡"; color: Theme.textBody; fontSize: Theme.fontSizeXs }
                            MText { text: "检测到创作或渲染软件处于前台时暂停占用独显"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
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
                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 1
                            MText { text: "让出显卡时改用 CPU 继续"; color: Theme.textBody; fontSize: Theme.fontSizeXs }
                            MText { text: "关闭则暂缓后台索引，待显存空闲后再自动恢复"; color: Theme.textMuted; fontSize: Theme.fontSizeXs }
                        }
                        MToggleSwitch {
                            compact: true
                            checked: localSec.fallbackCpu
                            onToggled: (next) => AiMcpController.saveLocalAiConfig({ fallbackToCpuOnYield: next })
                        }
                    }
                }
            }
        ]
    }
}
