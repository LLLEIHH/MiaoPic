// PreferencesLocalAiSection.qml — E2 独立本地多模态推理 Sidecar、硬件自动档位推荐、两档模型包与显存礼仪控制中心
pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import MiaoPic

ColumnLayout {
    id: localSec
    spacing: 10

    readonly property var cfg: AiMcpController.localAiConfig || ({})
    readonly property var hw: AiMcpController.hardwareProfile || ({})
    readonly property var guard: AiMcpController.vramGuardDecision || ({})
    readonly property var worker: AiMcpController.localWorkerStatus || ({})
    readonly property var vecStats: AiMcpController.vectorStats || ({})
    readonly property var visualStats: (vecStats && vecStats.visual) ? vecStats.visual : ({})
    readonly property var textStats: (vecStats && vecStats.text) ? vecStats.text : ({})

    readonly property bool localEnabled: cfg.enabled !== false
    readonly property string activeTier: cfg.activeTier ? String(cfg.activeTier) : "auto"
    readonly property int idleSecs: Number(cfg.idleUnloadSecs || 30)
    readonly property int vramLimit: Number(cfg.vramLimitPercent || 75)
    readonly property bool yieldFg: cfg.yieldOnForegroundApps !== false
    readonly property bool fallbackCpu: cfg.fallbackToCpuOnYield !== false

    Component.onCompleted: AiMcpController.refreshLocalAiStatus()

    // 1. 硬件探测与显存礼仪实时看板
    MSettingsRow {
        title: "本地视觉引擎与显存礼仪（离线 Sidecar）"
        description: "独立子进程空闲自动退出，100% 归还显卡 VRAM，不与 PS / Blender / ComfyUI 抢显存"

        RowLayout {
            spacing: 6
            MButton {
                text: localSec.localEnabled ? "已启用" : "已停用"
                compact: true
                active: localSec.localEnabled
                onClicked: AiMcpController.saveLocalAiConfig({ enabled: !localSec.localEnabled })
            }
            MButton {
                text: "释放显存"
                compact: true
                enabled: Boolean(localSec.worker.running)
                onClicked: AiMcpController.stopLocalWorker()
            }
            MButton {
                text: "刷新探测"
                compact: true
                onClicked: AiMcpController.refreshLocalAiStatus()
            }
        }

        footer: [
            Rectangle {
                Layout.fillWidth: true
                implicitHeight: hwCol.implicitHeight + 20
                radius: Theme.radiusSm
                color: Theme.isDark ? "#18FFFFFF" : "#120F172A"
                border.width: 1
                border.color: Theme.isDark ? "#26FFFFFF" : "#220F172A"

                ColumnLayout {
                    id: hwCol
                    anchors { left: parent.left; right: parent.right; top: parent.top; margins: 10 }
                    spacing: 6

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 8
                        MText {
                            Layout.fillWidth: true
                            text: String(localSec.hw.gpuName || "正在探测硬件...")
                                + (Number(localSec.hw.dedicatedVramMb || 0) > 0
                                    ? (" · 显存 " + (Number(localSec.hw.dedicatedVramMb) / 1024.0).toFixed(1) + " GB")
                                    : "")
                                + (Number(localSec.hw.systemRamMb || 0) > 0
                                    ? (" · 内存 " + (Number(localSec.hw.systemRamMb) / 1024.0).toFixed(0) + " GB")
                                    : "")
                            color: Theme.textEmphasis
                            fontSize: Theme.fontSizeXs
                            fontWeight: Theme.weightEmphasis
                            elideRight: true
                        }
                        MPill {
                            label: localSec.worker.running
                                ? ("推理运行中 · PID " + Number(localSec.worker.pid || 0) + " (" + Number(localSec.worker.idleRemainingSecs || 0) + "s 后释放)")
                                : "已休眠 · 0 VRAM"
                            active: Boolean(localSec.worker.running)
                        }
                    }

                    // 显存占用进度条
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 8
                        visible: Number(localSec.hw.dedicatedVramMb || 0) > 0

                        MText {
                            text: "当前显存水位 " + Math.round(Number(localSec.hw.vramUsagePercent || 0)) + "%"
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
                            text: "礼仪上限 " + localSec.vramLimit + "%"
                            color: Theme.textMuted
                            fontSize: Theme.fontSizeXs
                        }
                    }

                    // 自动推荐横幅
                    MText {
                        Layout.fillWidth: true
                        visible: String(localSec.hw.recommendationReason || "").length > 0
                        text: "硬件推荐：" + String(localSec.hw.recommendationReason || "")
                        color: Theme.accent
                        fontSize: Theme.fontSizeXs
                        wrap: true
                    }

                    MText {
                        Layout.fillWidth: true
                        visible: String(localSec.guard.reason || "").length > 0
                        text: "调度状态：" + String(localSec.guard.reason || "")
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                        wrap: true
                    }
                }
            }
        ]
    }

    // 2. 两档按需模型包（Lite 轻量流畅档 / Pro 高精度多语档）
    MSettingsRow {
        title: "本地多模态模型包（两档按需下载）"
        description: "主安装包零模型体积负担；切换档位后按 modelKey 隔离向量空间，不混用"

        MOptionChipsRow {
            model: [
                { id: "auto", label: "自动推荐" },
                { id: "lite", label: "轻量档 Lite" },
                { id: "pro", label: "高精度档 Pro" }
            ]
            currentValue: localSec.activeTier
            onSelected: (v) => AiMcpController.setLocalModelTier(String(v))
        }

        footer: [
            ColumnLayout {
                Layout.fillWidth: true
                spacing: 8

                Repeater {
                    model: AiMcpController.modelPacks
                    delegate: Rectangle {
                        id: packCard
                        required property var modelData
                        readonly property string tierId: String(modelData.tier || "lite")
                        readonly property string stateStr: String(modelData.installState || "not_installed")
                        readonly property bool isReady: stateStr === "ready"

                        Layout.fillWidth: true
                        implicitHeight: packCol.implicitHeight + 18
                        radius: Theme.radiusSm
                        color: Boolean(modelData.active)
                            ? (Theme.isDark ? "#222563EB" : "#142563EB")
                            : (Theme.isDark ? "#12FFFFFF" : "#0D0F172A")
                        border.width: Boolean(modelData.active) ? 1.5 : 1
                        border.color: Boolean(modelData.active)
                            ? Theme.accentRing
                            : (Theme.isDark ? "#24FFFFFF" : "#1F0F172A")

                        ColumnLayout {
                            id: packCol
                            anchors { left: parent.left; right: parent.right; top: parent.top; margins: 9 }
                            spacing: 5

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6

                                MText {
                                    text: String(packCard.modelData.title || "")
                                    color: Theme.textEmphasis
                                    fontSize: Theme.fontSizeSm
                                    fontWeight: Theme.weightEmphasis
                                }
                                MPill {
                                    visible: Boolean(packCard.modelData.recommended)
                                    label: "硬件推荐"
                                    active: true
                                }
                                MPill {
                                    visible: Boolean(packCard.modelData.active)
                                    label: "当前生效"
                                    active: false
                                }
                                Item { Layout.fillWidth: true }
                                MText {
                                    text: packCard.isReady
                                        ? "已就绪"
                                        : (packCard.stateStr === "partial" ? "部分文件" : "未下载（离线视觉引擎可用）")
                                    color: packCard.isReady ? Theme.statusOk : Theme.textMuted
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
                                spacing: 8
                                MText {
                                    Layout.fillWidth: true
                                    text: "视觉：" + String(packCard.modelData.visionModelName || "")
                                        + " · OCR：" + String(packCard.modelData.ocrModelName || "")
                                        + " · 约 " + Number(packCard.modelData.estimatedDownloadMb || 0) + " MB"
                                        + " · 峰值显存 ~" + (Number(packCard.modelData.peakVramMb || 0) / 1024.0).toFixed(1) + " GB"
                                    color: Theme.textSecondary
                                    fontSize: Theme.fontSizeXs
                                    wrap: true
                                }

                                MButton {
                                    text: packCard.isReady ? "重新校验" : "按需下载"
                                    variant: packCard.isReady ? "default" : "primary"
                                    compact: true
                                    enabled: !AiMcpController.aiTaskRunning
                                    onClicked: AiMcpController.downloadModelPack(packCard.tierId)
                                }
                                MButton {
                                    visible: packCard.stateStr !== "not_installed"
                                    text: "卸载"
                                    variant: "danger"
                                    compact: true
                                    enabled: !AiMcpController.aiTaskRunning
                                    onClicked: AiMcpController.uninstallModelPack(packCard.tierId)
                                }
                            }
                        }
                    }
                }

                // 镜像源快捷配置
                RowLayout {
                    Layout.fillWidth: true
                    spacing: 6
                    MText {
                        text: "下载镜像源"
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                    }
                    MTextField {
                        id: mirrorInput
                        Layout.fillWidth: true
                        text: String(localSec.cfg.mirrorBaseUrl || "https://huggingface.co")
                        placeholder: "https://huggingface.co 或 https://hf-mirror.com"
                    }
                    MButton {
                        text: "国内镜像"
                        compact: true
                        onClicked: {
                            mirrorInput.text = "https://hf-mirror.com"
                            AiMcpController.saveLocalAiConfig({ mirrorBaseUrl: "https://hf-mirror.com" })
                        }
                    }
                    MButton {
                        text: "保存"
                        compact: true
                        onClicked: AiMcpController.saveLocalAiConfig({ mirrorBaseUrl: mirrorInput.text.trim() })
                    }
                }
            }
        ]
    }

    // 3. 显存礼仪精细调节
    MSettingsRow {
        title: "显存礼仪策略"
        description: "控制空闲自动退显存时长、显存水位上限与专业图形软件前台让步行为"

        footer: [
            ColumnLayout {
                Layout.fillWidth: true
                spacing: 8

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8
                    MText {
                        text: "空闲自动退显存"
                        Layout.preferredWidth: 112
                        color: Theme.textMuted
                        fontSize: Theme.fontSizeXs
                    }
                    MOptionChipsRow {
                        model: [
                            { id: 15, label: "15 秒" },
                            { id: 30, label: "30 秒（推荐）" },
                            { id: 60, label: "60 秒" },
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
                        text: "后台显存上限"
                        Layout.preferredWidth: 112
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

                Flow {
                    Layout.fillWidth: true
                    spacing: 6
                    MButton {
                        text: localSec.yieldFg ? "✓ 前台 PS/Blender/ComfyUI 自动让步" : "○ 前台专业软件自动让步（关）"
                        compact: true
                        active: localSec.yieldFg
                        onClicked: AiMcpController.saveLocalAiConfig({ yieldOnForegroundApps: !localSec.yieldFg })
                    }
                    MButton {
                        text: localSec.fallbackCpu ? "✓ 让步时降级低优先级 CPU 续跑" : "○ 让步时暂停等待 GPU 空闲"
                        compact: true
                        active: localSec.fallbackCpu
                        onClicked: AiMcpController.saveLocalAiConfig({ fallbackToCpuOnYield: !localSec.fallbackCpu })
                    }
                }
            }
        ]
    }

    // 4. 双轨向量索引（视觉 f16 SIMD + 文本）与本地离线 OCR 操作区
    MSettingsRow {
        title: "本地视觉索引与离线 OCR"
        description: "视觉轨已索引 " + Number(localSec.visualStats.indexedAssets || 0)
            + " / " + Number(localSec.vecStats.totalAssets || 0)
            + " 项（支持灯箱局部框选搜图与离线以文搜图）· 文本轨 "
            + Number(localSec.textStats.indexedAssets || 0) + " 项"

        RowLayout {
            spacing: 6
            MButton {
                text: AiMcpController.aiTaskRunning ? "处理中..." : "构建视觉索引"
                variant: "primary"
                compact: true
                enabled: LibraryController.libraryOpen && !LibraryController.readOnly && !AiMcpController.aiTaskRunning
                onClicked: AiMcpController.buildVisualIndex([])
            }
            MButton {
                text: "批量本地 OCR"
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
